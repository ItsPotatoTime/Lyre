//! Lyre's Explorer shell, drawn natively by Rune.
//!
//! Additive experiment on `feat/rune-native-ui`: the Windows 11 Explorer shell
//! from the reference captures, rendered by Rune's GPU renderer instead of a
//! Tauri webview. The default window reads a real directory; named scenes
//! reproduce the four reference views so a headless PNG can be compared to them.
//!
//!   bun dev:rune
//!   bun buildit --rune
//!   cargo run -- --snap downloads.png --scene downloads --size 1076x600 --scale 1
//!
//! Out of scope for this slice: independent tab history, file operations, OS
//! drag-and-drop, system context menus, real shell thumbnails, and the reveal
//! highlight.

// A release build is a window, not a console program: without this, Windows
// allocates a console for it and shows one alongside the window. Debug builds
// keep it, because that is where the tracing and `--snap` output goes.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use rune::color::hex;
use rune::{
    Align, AppSpec, Color, Curve, Cursor, Cx, Easing, El, GrowthSpec, Image, ImageCache, Key, KeyEvent, LineCap,
    Live, Phase, Pixels, ScrollSpec, Shape, Span, Spring, SurfaceFit, TextEdit, TextStyle,
    Transition, Tx, WindowOptions, WindowSpec, canvas, col, el, row, run_windows, text, text_input,
};

mod cloud;
mod cloudui;
mod defaultmanager;
mod fileops;
mod frame;
mod imagery;
mod instance;
mod known;
mod legacy;
mod metadata;
mod multiwin;
mod openwith;
mod osdrag;
mod picker;
mod search;
mod shell;
mod shellmenu;
mod shortcut;
mod theme;
mod updates;
mod volumes;
mod wallpaper;
mod watch;
mod winkey;

// Metrics and colours sampled from the four reference captures. The chrome is
// three distinct bands, not one surface: a near-black tab strip, a Mica-tinted
// address row, and a command bar that shares the work area's neutral charcoal.
const TAB_H: f32 = 38.0;
/// The smallest the window can be dragged to. Everything in the chrome is
/// fixed height, so this leaves the body its last usable band; the rail narrows
/// itself and the command bar drops its words well before here.
const MIN_W: f32 = 400.0;
const MIN_H: f32 = 280.0;
const TAB_ITEM_H: f32 = 30.0;
const ADDRESS_H: f32 = 46.0;
const COMMAND_H: f32 = 44.0;
const STATUS_H: f32 = 24.0;
const RAIL_W: f32 = 155.0;
const HEADER_H: f32 = 32.0;
const GROUP_H: f32 = 28.0;
const ROW_H: f32 = 28.0;
const FIELD_H: f32 = 30.0;
const PREVIEW_W: f32 = 300.0;
const GUTTER_W: f32 = 12.0;
const NAME_W: f32 = 260.0;
const DATE_W: f32 = 140.0;
const TYPE_W: f32 = 120.0;
const SIZE_W: f32 = 80.0;
/// The column-divider grab zone: a hairline centred in a wider drag target.
const COL_SEP_W: f32 = 8.0;
const MENU_W: f32 = 248.0;
/// The More and context menus carry longer labels ("Stop opening folders with
/// Lyre", shell verbs) than the command-bar flyouts, so they get extra room.
const MENU_W_WIDE: f32 = 288.0;
const MENU_ROW_H: f32 = 30.0;
/// Fluent's decelerate curve (DESIGN.md, Motion): a flyout arrives fast and
/// settles gently, so it feels quick without snapping into place.
const DECELERATE: Easing = Easing::cubic(0.1, 0.9, 0.2, 1.0);
/// How long a menu takes to open and to close, in seconds (DESIGN.md: 167 ms
/// in, a shorter 83 ms out so a dismissed menu never lingers).
const MENU_ENTER: f32 = 0.167;
const MENU_EXIT: f32 = 0.083;

/// Which right-click menu an item belongs to: the customize dialog has a tab
/// for each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuScope {
    /// A file or folder.
    Items,
    /// The empty area of a folder.
    Background,
}

/// Every context-menu item of Lyre's own that the customize dialog can turn off,
/// by stable id, in the order the menu shows them.
const CUSTOM_ITEMS: &[(&str, &str, MenuScope)] = &[
    ("open", "Open", MenuScope::Items),
    ("open-tab", "Open in new tab", MenuScope::Items),
    ("open-with", "Open with…", MenuScope::Items),
    ("open-location", "Open file location", MenuScope::Items),
    ("favorite", "Add to favorites", MenuScope::Items),
    ("pin", "Pin to sidebar", MenuScope::Items),
    ("copy-path", "Copy path", MenuScope::Items),
    ("wallpaper", "Set as wallpaper", MenuScope::Items),
    ("rename", "Rename", MenuScope::Items),
    ("cut", "Cut", MenuScope::Items),
    ("copy", "Copy", MenuScope::Items),
    ("delete", "Delete", MenuScope::Items),
    ("properties", "Properties", MenuScope::Items),
    ("new-folder", "New folder", MenuScope::Background),
    ("new-file", "New file", MenuScope::Background),
    ("paste", "Paste", MenuScope::Background),
    ("sort", "Sort by", MenuScope::Background),
    ("view", "View", MenuScope::Background),
    ("refresh", "Refresh", MenuScope::Background),
    ("select-all", "Select all", MenuScope::Background),
];

// Explorer sets its body and chrome text in 14px Segoe UI; only the quiet
// secondary lines (status, "Stored locally", preview details) drop to 12px.
const CAPTION: TextStyle = TextStyle::new(12.0, 400.0).lh(16.0);
const UI_TEXT: TextStyle = TextStyle::new(14.0, 400.0).lh(20.0);
const ROW_TEXT: TextStyle = TextStyle::new(14.0, 400.0).lh(20.0);
const TILE_TEXT: TextStyle = TextStyle::new(14.0, 600.0).lh(20.0);
const GROUP_TEXT: TextStyle = TextStyle::new(14.0, 600.0).lh(20.0);
const DIALOG_TITLE: TextStyle = TextStyle::new(18.0, 600.0).lh(24.0);

fn c(s: &str) -> Color {
    hex(s).expect("authored hex literal")
}

#[derive(Clone, Copy)]
struct Paint {
    title: Color,
    tab: Color,
    toolbar: Color,
    command: Color,
    content: Color,
    status: Color,
    field: Color,
    field_line: Color,
    line: Color,
    soft_line: Color,
    text: Color,
    secondary: Color,
    tertiary: Color,
    disabled: Color,
    accent: Color,
    accent_fill: Color,
    accent_ink: Color,
    hover: Color,
    press: Color,
    rail_sel: Color,
    row_sel: Color,
    sel_line: Color,
    focus_line: Color,
    scroll_thumb: Color,
    thumb_bg: Color,
    pill_off: Color,
    close_hover: Color,
    menu: Color,
    menu_line: Color,
    hair: f32,
    radius: f32,
}

fn paint_base(dark: bool, scale: f32) -> Paint {
    let hair = 1.0 / scale;
    let radius = 8.0;
    if dark {
        Paint {
            title: c("#000d17"),
            tab: c("#202429"),
            toolbar: c("#1a2127"),
            command: c("#191919"),
            content: c("#191919"),
            status: c("#1c1c1c"),
            field: c("#272e33"),
            field_line: c("#3a4148"),
            line: c("#3a3a3a"),
            soft_line: c("#2b2b2b"),
            text: c("#ffffff"),
            secondary: c("#e3e3e3"),
            tertiary: c("#adadad"),
            disabled: c("#6e6e6e"),
            accent: c("#4cc2ff"),
            accent_fill: c("#0078d4"),
            // White, as Fluent puts on #0078d4: the dark navy it had was
            // about 3:1 against the fill and unreadable on primary buttons.
            accent_ink: c("#ffffff"),
            hover: Color::WHITE.alpha(0.055),
            press: Color::WHITE.alpha(0.028),
            rail_sel: c("#2d2d2d"),
            row_sel: c("#2a2d31"),
            sel_line: c("#454545"),
            focus_line: c("#505050"),
            scroll_thumb: c("#6e6e6e"),
            thumb_bg: c("#222222"),
            pill_off: c("#272727"),
            close_hover: c("#c42b1c"),
            menu: c("#2b2b2b"),
            menu_line: c("#454545"),
            hair,
            radius,
        }
    } else {
        Paint {
            title: c("#e9edf2"),
            tab: c("#ffffff"),
            toolbar: c("#f4f6f8"),
            command: c("#fbfbfb"),
            content: c("#ffffff"),
            status: c("#f3f3f3"),
            field: c("#ffffff"),
            field_line: c("#dfe3e8"),
            line: c("#e2e2e2"),
            soft_line: c("#ededed"),
            text: c("#1b1b1b"),
            secondary: c("#484848"),
            tertiary: c("#6c6c6c"),
            disabled: c("#a2a2a2"),
            accent: c("#005fb8"),
            accent_fill: c("#0067c0"),
            accent_ink: c("#ffffff"),
            hover: Color::BLACK.alpha(0.045),
            press: Color::BLACK.alpha(0.025),
            rail_sel: c("#eaeaea"),
            row_sel: c("#e9f2fc"),
            sel_line: c("#c8dcef"),
            focus_line: c("#909090"),
            scroll_thumb: c("#b4b4b4"),
            thumb_bg: c("#f0f0f0"),
            pill_off: c("#f0f0f0"),
            close_hover: c("#c42b1c"),
            menu: c("#ffffff"),
            menu_line: c("#e5e5e5"),
            hair,
            radius,
        }
    }
}

/// The palette for this frame. Built-ins are unchanged; Custom applies
/// contrast-safe derived accent colors, tinted surfaces, and corner profile.
fn paint(s: &App, scale: f32) -> Paint {
    let mut p = paint_base(s.dark, scale);
    if s.theme == theme::Theme::Custom {
        let pal = theme::derive_custom_colors(s.dark, &s.custom);
        p.accent = pal.accent;
        p.accent_fill = pal.accent_fill;
        p.accent_ink = pal.accent_ink;
        p.title = pal.title;
        p.toolbar = pal.toolbar;
        p.tab = pal.tab_active;
        p.menu = pal.menu;
        p.content = pal.content;
        p.rail_sel = pal.rail_sel;
        p.row_sel = pal.row_sel;
        p.sel_line = pal.sel_line;
        p.radius = s.custom.corners.radius();
    }
    p
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Folder,
    Image,
    Video,
    Audio,
    Pdf,
    Document,
    Sheet,
    Slides,
    Code,
    Text,
    Archive,
    App,
    Other,
}

fn classify(name: &str, is_dir: bool) -> Kind {
    if is_dir {
        return Kind::Folder;
    }
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" | "ico" => Kind::Image,
        "mp4" | "mkv" | "mov" | "avi" | "webm" => Kind::Video,
        "mp3" | "wav" | "flac" | "ogg" | "m4a" => Kind::Audio,
        "pdf" => Kind::Pdf,
        "doc" | "docx" | "odt" | "rtf" => Kind::Document,
        "xls" | "xlsx" | "csv" | "ods" => Kind::Sheet,
        "ppt" | "pptx" | "odp" => Kind::Slides,
        "rs" | "ts" | "tsx" | "js" | "jsx" | "py" | "go" | "c" | "h" | "cpp" | "json" | "toml"
        | "yml" | "yaml" | "css" | "html" | "md" | "sh" => Kind::Code,
        "txt" | "log" | "ini" | "cfg" => Kind::Text,
        "zip" | "7z" | "rar" | "gz" | "tar" | "bz2" | "xz" => Kind::Archive,
        "exe" | "msi" | "appx" | "app" | "deb" | "rpm" => Kind::App,
        _ => Kind::Other,
    }
}

fn kind_label(k: Kind) -> &'static str {
    match k {
        Kind::Folder => "File folder",
        Kind::Image => "PNG File",
        Kind::Video => "Video",
        Kind::Audio => "Audio",
        Kind::Pdf => "PDF document",
        Kind::Document => "Document",
        Kind::Sheet => "Spreadsheet",
        Kind::Slides => "Presentation",
        Kind::Code => "Source file",
        Kind::Text => "Text document",
        Kind::Archive => "Compressed Archive",
        Kind::App => "Application",
        Kind::Other => "File",
    }
}

/// The Type column's text for a file: the system's own name for its type (as
/// Explorer shows it), else a name by extension, else the kind's.
pub(crate) fn type_label_for(name: &str, is_dir: bool, kind: Kind) -> String {
    if is_dir {
        return kind_label(Kind::Folder).to_string();
    }
    if let Some(system) = imagery::type_name(name) {
        return system;
    }
    let ext = Path::new(name).extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
    let known = match ext.as_str() {
        "jpg" | "jpeg" | "jfif" => "JPEG image",
        "png" => "PNG image",
        "gif" => "GIF image",
        "svg" => "SVG image",
        "webp" => "WebP image",
        "bmp" => "BMP image",
        "heic" | "heif" => "HEIF image",
        "tif" | "tiff" => "TIFF image",
        "ico" => "Icon",
        "mp4" | "m4v" => "MP4 video",
        "mkv" => "Matroska video",
        "mov" => "QuickTime video",
        "webm" => "WebM video",
        "avi" => "AVI video",
        "mp3" => "MP3 audio",
        "wav" => "WAV audio",
        "flac" => "FLAC audio",
        "ogg" | "opus" => "Ogg audio",
        "m4a" => "MPEG-4 audio",
        "pdf" => "PDF document",
        "doc" | "docx" => "Word document",
        "xls" | "xlsx" => "Excel spreadsheet",
        "ppt" | "pptx" => "PowerPoint presentation",
        "odt" => "OpenDocument text",
        "ods" => "OpenDocument spreadsheet",
        "odp" => "OpenDocument presentation",
        "txt" | "log" => "Text document",
        "md" => "Markdown document",
        "html" | "htm" => "HTML document",
        "css" => "CSS stylesheet",
        "js" | "mjs" => "JavaScript file",
        "ts" => "TypeScript file",
        "json" => "JSON file",
        "xml" => "XML document",
        "csv" => "CSV file",
        "rs" => "Rust source file",
        "py" => "Python script",
        "sh" => "Shell script",
        "zip" => "ZIP archive",
        "7z" => "7-Zip archive",
        "rar" => "RAR archive",
        "tar" => "Tar archive",
        "gz" | "tgz" => "Gzip archive",
        "exe" => "Application",
        "msi" => "Windows Installer package",
        "dll" => "Application extension",
        "lnk" => "Shortcut",
        "iso" => "Disc image",
        "deb" => "Debian package",
        "appimage" => "AppImage application",
        _ => "",
    };
    if !known.is_empty() {
        known.to_string()
    } else if !ext.is_empty() && kind == Kind::Other {
        format!("{} File", ext.to_ascii_uppercase())
    } else {
        kind_label(kind).to_string()
    }
}

/// Installers are the one place Explorer shows a different mark per file; a
/// stable name hash stands in for each application's own icon.
fn app_color(name: &str) -> &'static str {
    const PALETTE: [&str; 6] = [
        "#3b82c4", "#e0518c", "#1f9e6e", "#8b5cf6", "#e0642a", "#2f6fd0",
    ];
    let h = name
        .bytes()
        .fold(0u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32));
    PALETTE[(h as usize) % PALETTE.len()]
}

#[derive(Clone)]
pub(crate) struct Entry {
    name: String,
    path: String,
    is_dir: bool,
    size: u64,
    modified: String,
    /// The raw modified time (Unix seconds, signed for pre-1970), for sorting and grouping.
    modified_at: Option<i64>,
    type_label: String,
    kind: Kind,
    /// The hidden attribute (a dotfile on Unix); `system` marks protected OS
    /// files on Windows, which stay hidden unless both toggles allow them.
    hidden: bool,
    system: bool,
    /// Fixtures carry display-ready size strings; real scans carry byte counts.
    fixture: bool,
    fixture_size: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum View {
    /// The landing page: recent files and favorites. A place rather than a
    /// folder, so it has no parent and nothing on disk to scan.
    QuickAccess,
    Files,
    ThisPc,
    /// The Pictures library as a date-grouped photo grid.
    Gallery,
    /// The platform's Recycle Bin, listed from its own records.
    RecycleBin,
    /// The linked cloud drives, as cards.
    Cloud,
    /// A folder inside a cloud drive. `root` holds its `cloud://` address.
    Remote,
}

/// Which place a window is showing.
///
/// The rail lights a row from this and nothing else, so exactly one row can be
/// selected: the one whose place the window is actually in. Remembering the
/// pressed row in a field instead is what let a stale row stay lit beside the
/// new one, and left This PC selected while a pinned folder was on screen.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Place {
    Home,
    Gallery,
    QuickAccess,
    Desktop,
    Downloads,
    Documents,
    Pictures,
    Music,
    Videos,
    ThisPc,
    /// Cloud drives. It took Network's row, and its index.
    Cloud,
    RecycleBin,
    /// A folder that is none of the built-in places: a pinned folder, or any
    /// folder reached through one.
    Folder,
}

impl Place {
    /// The rail index, shared with `place_path` and the rail element keys.
    fn index(self) -> usize {
        match self {
            Place::Home => 0,
            Place::Gallery => 1,
            Place::QuickAccess => 2,
            Place::Desktop => 3,
            Place::Downloads => 4,
            Place::Documents => 5,
            Place::Pictures => 6,
            Place::Music => 7,
            Place::Videos => 8,
            Place::ThisPc => 9,
            Place::Cloud => 10,
            // Appended: stored hidden_places are raw indices and must not shift.
            Place::RecycleBin => 11,
            Place::Folder => usize::MAX,
        }
    }
}

/// The folders the built-in places stand for, apart from Home, which is the
/// home directory itself. One table, so the rail, the drop targets and the
/// place lookup cannot drift apart.
const PLACE_FOLDERS: [(Place, &str); 6] = [
    (Place::Desktop, "Desktop"),
    (Place::Downloads, "Downloads"),
    (Place::Documents, "Documents"),
    (Place::Pictures, "Pictures"),
    (Place::Music, "Music"),
    (Place::Videos, "Videos"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Details,
    List,
    Tiles,
    Grid,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    Folders,
    Documents,
    Images,
    Video,
    Audio,
    Archives,
    Code,
}

impl Filter {
    fn label(self) -> &'static str {
        match self {
            Filter::All => "All items",
            Filter::Folders => "Folders",
            Filter::Documents => "Documents",
            Filter::Images => "Images",
            Filter::Video => "Video",
            Filter::Audio => "Audio",
            Filter::Archives => "Compressed archives",
            Filter::Code => "Code and programs",
        }
    }

    fn matches(self, e: &Entry) -> bool {
        match self {
            Filter::All => true,
            Filter::Folders => e.is_dir,
            Filter::Documents => matches!(
                e.kind,
                Kind::Pdf | Kind::Document | Kind::Sheet | Kind::Slides | Kind::Text
            ),
            Filter::Images => e.kind == Kind::Image,
            Filter::Video => e.kind == Kind::Video,
            Filter::Audio => e.kind == Kind::Audio,
            Filter::Archives => e.kind == Kind::Archive,
            Filter::Code => matches!(e.kind, Kind::Code | Kind::App),
        }
    }
}

/// A command-bar flyout, anchored below its trigger in window points.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DropMenu {
    New,
    Sort,
    View,
    Filter,
    More,
    Subfolders,
    /// The picker's file types.
    PickType,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CtxScope {
    Item,
    Background,
    Place,
    Favorite,
    Pinned,
    Volume,
    /// A drive card on the Cloud page; the target is its index.
    Cloud,
}

/// The one open menu: a command-bar flyout or a right-click context menu.
#[derive(Clone)]
enum Menu {
    Drop { kind: DropMenu, x: f32, y: f32 },
    Context { scope: CtxScope, target: usize, x: f32, y: f32 },
}

#[derive(Clone, Copy)]
enum Fixture {
    QuickAccess,
    Downloads,
    Screenshots,
    ThisPc,
}

/// The "Open with" submenu's apps for one file. `data` is None while the
/// worker is still asking; `icons` follows `data.apps`, one per app.
struct OpenWithList {
    path: String,
    data: Option<openwith::OpenWith>,
    icons: Vec<Option<Pixels>>,
}

/// The file operation running in the background, as the status bar shows it.
#[derive(Clone)]
struct Transfer {
    label: &'static str,
    name: String,
    done: usize,
    total: usize,
    done_bytes: u64,
    total_bytes: u64,
    started_at: Instant,
    last_speed_at: Instant,
    last_speed_bytes: u64,
    speed_bps: f64,
    stopping: bool,
}

impl Transfer {
    fn new(label: &'static str, total: usize) -> Self {
        let now = Instant::now();
        Self {
            label,
            name: String::new(),
            done: 0,
            total,
            done_bytes: 0,
            total_bytes: 0,
            started_at: now,
            last_speed_at: now,
            last_speed_bytes: 0,
            speed_bps: 0.0,
            stopping: false,
        }
    }
}

/// What the shell-menu thread reports back.
enum ShellMsg {
    /// Windows' menu for a target, or why it could not be read.
    Built(shellmenu::Target, shellmenu::Wanted, Result<shellmenu::Built, String>),
    /// An item of it ran, or why it did not.
    Ran(Result<(), String>),
}

/// What a folder scan reports back from its worker thread.
enum ScanMsg {
    /// How many entries have been read so far.
    Progress(usize),
    Done(Box<ScanDone>),
}

/// A finished scan. `path` is what it was asked for, so an answer that lands
/// after the person has moved on can be recognised and dropped.
struct ScanDone {
    path: PathBuf,
    entries: Vec<Entry>,
    scan_ms: f64,
    cancelled: bool,
}

/// Messages from the operation worker thread, drained in `poll`.
enum OpMsg {
    Progress(fileops::Progress),
    Done {
        outcome: Result<usize, String>,
        /// What it did, in the form that can be taken back.
        undo: Option<Undo>,
    },
}

/// One finished file operation, in the form that can be taken back: what Ctrl+Z
/// reverses and Ctrl+Y does again.
#[derive(Clone)]
enum Undo {
    /// A name changed.
    Rename { from: PathBuf, to: PathBuf },
    /// A folder was made.
    Made { path: PathBuf },
    /// An empty file was made.
    MadeFile { path: PathBuf },
    /// Items were copied here, so taking it back deletes the copies. `replaced`
    /// holds what a Replace set aside, so undo can put the earlier state back.
    Copied {
        pairs: Vec<(PathBuf, PathBuf)>,
        replaced: Vec<fileops::Replaced>,
    },
    /// Items were moved away, so taking it back puts each one back. `replaced`
    /// keeps what a Cut+Replace overwrote, which must also come back on undo.
    Moved {
        pairs: Vec<(PathBuf, PathBuf)>,
        replaced: Vec<fileops::Replaced>,
    },
    /// Items went to the trash, so taking it back brings them out again.
    Trashed { items: Vec<fileops::Trashed> },
}

/// Messages from the update worker thread, drained in `poll`.
enum UpdateMsg {
    Checked(Result<Option<updates::Offer>, String>),
    Progress(u64, Option<u64>),
    Installing,
    Done(Result<(), String>),
}

/// A shell icon request for the icon worker. Extraction reads executables and
/// shortcuts from disk, so it must never run on the UI thread.
struct IconJob {
    key: String,
    path: String,
    is_dir: bool,
    /// Look the icon up by the name's type alone, reading no file.
    by_type: bool,
    px: u32,
}

/// The icon worker's answer, drained in `poll`.
struct IconDone {
    key: String,
    picture: Option<(u32, u32, Vec<u8>)>,
}

/// A modal dialog: delete confirmation, paste conflict, rename, new folder or
/// file, default manager, update, or which application opens a file.
enum Dialog {
    Delete { permanent: bool, paths: Vec<PathBuf> },
    BinDelete { item: fileops::BinItem },
    BinEmpty,
    PasteConflict { mode: fileops::Mode, sources: Vec<PathBuf>, target: PathBuf },
    Rename { path: PathBuf, edit: TextEdit },
    NewFolder { parent: PathBuf, edit: TextEdit },
    NewFile { parent: PathBuf, edit: TextEdit },
    DefaultManager,
    Update,
    /// What can be said about one item, gathered when the dialog opens.
    Properties(Box<metadata::Details>),
    /// `data` is None while the platform is still being asked; `selected` holds
    /// the app id the Open button would launch.
    OpenWith {
        path: String,
        name: String,
        data: Option<openwith::OpenWith>,
        selected: Option<String>,
        remember: bool,
    },
}

/// A rubber-band selection in the rows' content coordinates. `base` is the
/// selection kept when the drag adds to it with Ctrl/Cmd held, and `auto_scroll`
/// is the direction the band is pushing the viewport (-1 up, 1 down, 0 none).
#[derive(Clone)]
struct Marquee {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    base: Vec<usize>,
    auto_scroll: i8,
}

/// Drops and hovers the OS drag session sent: hit-test the landing point and
/// copy drops in, keeping the staging alive until the paste finishes; light
/// the hovered target the way an internal drag does.
fn drain_osdrop(s: &mut App, tx: &mut Tx) -> bool {
    let mut msgs = Vec::new();
    if let Some(rx) = &s.osdrop_rx {
        while let Ok(m) = rx.try_recv() {
            msgs.push(m);
        }
    }
    let any = !msgs.is_empty();
    let mut hover = None;
    let mut end = false;
    for m in msgs {
        match m {
            osdrag::OsDragMsg::Drop(m) => {
                // OLE hands over screen pixels; the hit test wants window points.
                #[cfg(target_os = "windows")]
                let at = match frame::hwnd() {
                    Some(hwnd) => osdrag::win::to_window(hwnd, m.at.0, m.at.1, s.scale.get()),
                    None => m.at,
                };
                #[cfg(not(target_os = "windows"))]
                let at = m.at;
                apply_osdrop(tx, at, m.paths);
            }
            // Only the last hover of the frame matters, and a drop ends the
            // session with a leave, so the last word after a drop is always off.
            osdrag::OsDragMsg::Hover(at) => hover = Some(at),
            osdrag::OsDragMsg::End => end = true,
        }
    }
    if let Some(at) = hover {
        match at {
            None => s.os_hover = None,
            Some(at) => {
                #[cfg(target_os = "windows")]
                let at = match frame::hwnd() {
                    Some(hwnd) => osdrag::win::to_window(hwnd, at.0, at.1, s.scale.get()),
                    None => at,
                };
                tx.element_at(at.0, at.1, move |s: &mut App, picked, _tx: &mut Tx| {
                    s.os_hover = os_hover_key(s, picked.as_ref().map(|p| p.path()));
                });
            }
        }
    }
    if end {
        s.os_drag = None;
        s.os_hover = None;
    }
    any
}

/// The highlight key for the element under an OS drag: the same key an
/// internal drag's hit test produces, and nothing over unkeyed space.
fn os_hover_key(s: &App, picked: Option<&str>) -> Option<String> {
    let key = picked.map(|p| parse_drop_target(s, p).0).unwrap_or_default();
    (!key.is_empty()).then_some(key)
}

/// One staged drop at a window point: hit-test, then copy into the target.
fn apply_osdrop(tx: &mut Tx, at: (f32, f32), paths: Vec<PathBuf>) {
    if std::env::var_os("LYRE_TRACE").is_some() {
        eprintln!("[drop] apply at={at:?} paths={}", paths.len());
    }
    let shift = tx.mods().shift;
    tx.element_at(at.0, at.1, move |s: &mut App, picked, _tx: &mut Tx| {
        let picked_path = picked.as_ref().map(|p| p.path().to_string());
        let (_, target) = picked
            .map(|p| parse_drop_target(s, p.path()))
            .unwrap_or_default();
        let target = target.or_else(|| {
            matches!(s.view, View::Files | View::Gallery | View::Remote).then_some(DropTarget::Background)
        });
        if std::env::var_os("LYRE_TRACE").is_some() {
            eprintln!("[drop] pick path={picked_path:?} target={target:?}");
        }
        let Some(tp) = drop_target_path(s, target.as_ref()) else { return };
        // A drag that came from this window and is dropped back uses the same
        // volume rule as an internal drag; a drop from outside always copies.
        let labels: Vec<String> = paths.iter().map(|p| p.to_string_lossy().into_owned()).collect();
        let own = s.os_drag.as_ref().is_some_and(|p| *p == labels);
        s.os_drag = None;
        let mode = if own {
            drop_mode(s, &labels, target.as_ref(), shift)
        } else {
            fileops::Mode::Copy
        };
        s.os_hover = None;
        s.drop_staged.extend(paths.iter().cloned());
        paste_into(s, paths.clone(), mode, tp);
    });
}

/// A drop the host delivered (Linux, macOS): the element that took it names
/// the target. Our own macOS session keeps the volume rule with Shift;
/// anything from outside copies, as the old app did.
fn take_drop(s: &mut App, target: Option<DropTarget>, files: &[PathBuf], tx: &mut Tx) {
    let target = match target {
        Some(DropTarget::Background) if !matches!(s.view, View::Files | View::Gallery | View::Remote) => None,
        other => other,
    };
    let Some(tp) = drop_target_path(s, target.as_ref()) else { return };
    let paths: Vec<String> = files.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    let own = s.os_drag.as_ref().is_some_and(|p| *p == paths);
    s.os_drag = None;
    let mode = if own {
        drop_mode(s, &paths, target.as_ref(), tx.mods().shift)
    } else {
        fileops::Mode::Copy
    };
    let (staged, skipped) = osdrag::stage_with_skipped(files);
    s.drop_staged.extend(staged.iter().cloned());
    // The extracted virtual files have been snapshotted into staging; clean
    // them now rather than storing the originals for later release.
    osdrag::release_virtual(files);
    if skipped > 0 {
        s.notice = format!("{skipped} dragged item{} could not be prepared and were left out", if skipped == 1 { "" } else { "s" });
    }
    paste_into(s, staged, mode, tp);
}

/// What a row drag carries: the selection, or just the pressed row.
fn drag_paths(s: &App, ei: usize) -> Vec<PathBuf> {
    if s.selected.contains(&ei) {
        selected_paths(s)
    } else {
        vec![PathBuf::from(&entry_by_index(s, ei).path)]
    }
}

/// The icon the OS draws under the pointer once a drag leaves the window:
/// Lyre's own ghost is a window overlay and cannot follow it out there.
#[cfg(target_os = "windows")]
fn drag_preview(s: &App, ei: usize) -> Option<osdrag::DragPreview> {
    let path = if s.searching {
        s.search_hits.get(ei).map(|h| h.entry.path.clone())
    } else {
        s.entries.get(ei).map(|e| e.path.clone())
    }?;
    let is_dir = if s.searching {
        s.search_hits[ei].entry.is_dir
    } else {
        s.entries[ei].is_dir
    };
    let (width, height, rgba) = imagery::icon_rgba(&path, is_dir, 48)?;
    Some(osdrag::DragPreview { width, height, rgba })
}

/// On macOS the OS runs the drag session (rune's drag_out), so the row offers
/// its files there and hears the session's start and end; elsewhere the
/// pointer drag owns the gesture. Rune routes a press on an element with
/// `drag_out` to the OS session wherever it can start one (Windows too) and
/// never hands that element `on_drag`, so the row gets no `drag_out` at all
/// off macOS: an inert one there kills every internal drag.
fn os_drag_source(el: El, ei: usize) -> El {
    let el = if cfg!(target_os = "macos") { os_drag_out(el, ei) } else { el };
    el.on_drop_files(move |s: &mut App, files, tx: &mut Tx| {
        if !matches!(s.view, View::Files | View::Gallery | View::Remote) {
            return;
        }
        let target = if s.searching {
            s.search_hits
                .get(ei)
                .filter(|h| h.entry.is_dir)
                .map(|h| DropTarget::Folder(PathBuf::from(&h.entry.path)))
        } else {
            s.entries
                .get(ei)
                .filter(|e| e.is_dir)
                .map(|e| DropTarget::Folder(PathBuf::from(&e.path)))
        }
        .or(Some(DropTarget::Background));
        take_drop(s, target, files, tx);
    })
}

/// The row as a macOS drag session's source.
fn os_drag_out(el: El, ei: usize) -> El {
    el.drag_out(move |s: &App| {
        let mut item = rune::DragItem::new();
        // A drive item has no file on this computer for another app to take.
        if drag_paths(s, ei).iter().any(|p| cloudui::is_cloud_path(p)) {
            return None;
        }
        for p in drag_paths(s, ei) {
            item = item.file(p);
        }
        Some(item.allow(rune::DragOperation::Move))
    })
    .on_drag_start(move |s: &mut App, _tx: &mut Tx| {
        s.os_drag = Some(
            drag_paths(s, ei)
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect(),
        );
    })
    .on_drag_end(|s: &mut App, _outcome, _tx: &mut Tx| s.os_drag = None)
}

/// Where a drag would land: a folder path, a tab's folder, or the empty
/// background of the folder on screen.
#[derive(Clone, Debug, PartialEq)]
enum DropTarget {
    Folder(PathBuf),
    Tab(usize),
    Background,
}

/// An internal file drag in flight: the paths, the pointer in window points,
/// the hit-tested target and the copy/move decision for it.
#[derive(Clone)]
struct DragState {
    paths: Vec<String>,
    at: (f32, f32),
    shift: bool,
    target: Option<DropTarget>,
    /// The element key under the pointer, for the hover highlight.
    target_key: String,
    mode: fileops::Mode,
}

struct App {
    dark: bool,
    /// What was chosen: follow the desktop, or force one. `dark` is that choice
    /// resolved, and is what everything draws from.
    theme: theme::Theme,
    /// When the desktop was last asked, for following it while running.
    theme_at: Instant,
    /// Custom appearance configuration and visual effects.
    custom: theme::CustomTheme,
    custom_open: bool,
    custom_hex: TextEdit,
    custom_hex_invalid: bool,
    /// Whether the window was created with a transparent swapchain at launch.
    startup_transparent: bool,
    /// Last OS backdrop/appearance applied to the window handle.
    applied_backdrop: Option<(theme::BackdropStyle, bool)>,
    view: View,
    mode: Mode,
    preview: bool,
    contextual: bool,
    root: PathBuf,
    crumbs: Vec<String>,
    search: String,
    tab: String,
    entries: Vec<Entry>,
    /// The Recycle Bin records behind `entries`, in the same order.
    bin_items: Vec<fileops::BinItem>,
    /// (row index where the group starts, label).
    groups: Vec<(usize, String)>,
    /// Row indices into `entries` after search and sort. Never built rows.
    visible: Vec<usize>,
    selected: Vec<usize>,
    focused: Option<usize>,
    /// The entry a Shift-click or Shift-arrow range extends from.
    anchor: Option<usize>,
    /// A row briefly flashed after keyboard navigation, and when it was lit.
    reveal: Option<usize>,
    reveal_at: Option<std::time::Instant>,
    /// The rubber-band selection drag, in the rows' own content coordinates.
    marquee: Option<Marquee>,
    /// The internal file drag, and the window point its press started at.
    drag: Option<DragState>,
    drag_press: Option<(f32, f32)>,
    /// Details column widths (Name, Date, Type, Size) and the nav rail width.
    col_w: [f32; 4],
    rail_w: f32,
    count: usize,
    selection_detail: String,
    notice: String,
    search_edit: TextEdit,
    history: Vec<Spot>,
    forward: Vec<Spot>,
    sort: u8,
    sort_desc: bool,
    group_by_date: bool,
    filter: Filter,
    compact: bool,
    show_hidden: bool,
    /// Show hidden+system (protected OS) files; meaningful on Windows only.
    show_protected: bool,
    /// Show file extensions in names; off hides the suffix for files.
    show_extensions: bool,
    nav_open: bool,
    /// The single open flyout or context menu, if any.
    menu: Option<Menu>,
    /// Favorite paths (Home's Favorites tab) and pinned folder paths (the rail).
    favorites: Vec<String>,
    pinned: Vec<String>,
    /// Files opened in Lyre, most recent first, rebuilt into `entries` on the
    /// Home view so the rows behave like any other list.
    recent: Vec<String>,
    /// Context-menu item ids the person turned off in the customize dialog.
    menu_hidden: Vec<String>,
    /// Default-off items from Windows' menu the person turned on in the
    /// customize dialog.
    menu_shown: Vec<String>,
    /// Built-in rail places (3..=8) the person unpinned from the sidebar.
    hidden_places: Vec<usize>,
    customize_open: bool,
    /// Groups the person has opened in the customize list. A group opens and
    /// closes on a click, never on hover: hover made the list grow and shrink
    /// under the pointer, so it could not be scrolled.
    customize_expanded: Vec<String>,
    /// The file or folder the customize dialog was opened on, if any.
    customize_item: Option<String>,
    /// Which menu the customize dialog is showing.
    customize_tab: MenuScope,
    /// Whether Lyre may ask Windows for its own right-click menu, which is how
    /// other programs' items (Bitdefender, 7-Zip) are read. Off until the person
    /// turns it on: asking loads every installed shell extension into Lyre.
    shell_menu: bool,
    /// The last Windows menu read, for the open menu or the customize dialog,
    /// what it was read for, and when.
    shell_built: Option<shellmenu::Built>,
    shell_built_wanted: shellmenu::Wanted,
    shell_built_at: Option<Instant>,
    /// The target and items a read is under way for.
    shell_pending: Option<(shellmenu::Target, shellmenu::Wanted)>,
    /// An item of Windows' menu to run once the menu for a drive file's kept
    /// copy is read: the copy's path and the item's id.
    shell_run_after: Option<(String, String)>,
    /// Until when a right-click menu waits for that read before it shows.
    shell_hold: Option<Instant>,
    /// Whether the shell thread was started ahead of the first right-click.
    shell_warmed: bool,
    /// Why the last read failed, shown in the customize dialog.
    shell_error: Option<String>,
    shell_tx: std::sync::mpsc::Sender<ShellMsg>,
    shell_rx: std::sync::mpsc::Receiver<ShellMsg>,
    /// Signature of the persisted state; poll writes to disk when it changes.
    prefs_sig: String,
    /// The store this window read, and each setting as it last read or wrote
    /// it there (see `persist_to`).
    prefs_saved: RefCell<(String, std::collections::BTreeMap<String, serde_json::Value>)>,
    /// Real shell icons keyed by type/path, and decoded image previews by path.
    icon_cache: RefCell<HashMap<String, Pixels>>,
    /// The icon worker's channels and how many extractions are still running.
    icon_tx: std::sync::mpsc::Sender<IconJob>,
    icon_rx: std::sync::mpsc::Receiver<IconDone>,
    icons_pending: std::cell::Cell<usize>,
    /// Wakes the window from a worker thread; installed once the app handle
    /// exists, so a watch never needs a polling timer to be noticed.
    waker: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
    /// The live folder watch: one blocked kernel wait, replaced on navigation.
    watch: Option<watch::Handle>,
    watch_path: Option<PathBuf>,
    watch_rx: Option<std::sync::mpsc::Receiver<watch::Refreshed>>,
    /// Rescans of restored tab listings, which were snapshotted while another
    /// tab was on screen and missed everything that happened since.
    rescan_tx: std::sync::mpsc::Sender<watch::Refreshed>,
    rescan_rx: std::sync::mpsc::Receiver<watch::Refreshed>,
    /// A refresh that arrived while an inline rename owned its row.
    pending_refresh: Option<watch::Refreshed>,
    /// The address bar turned into a path editor; None shows breadcrumbs.
    address_edit: Option<TextEdit>,
    rect_crumb_tail: Live<[f32; 4]>,
    /// Subfolders listed by the breadcrumb tail dropdown, read when it opens.
    tail_folders: Vec<(String, String)>,
    /// Drops the OS thread staged and handed over, and the staging roots the
    /// running paste still needs alive.
    /// This window's end of its OS drop channel: its drop target sends here, and
    /// so does a drag-out it starts.
    osdrop_tx: std::sync::mpsc::Sender<osdrag::OsDragMsg>,
    osdrop_rx: Option<std::sync::mpsc::Receiver<osdrag::OsDragMsg>>,
    drop_staged: Vec<PathBuf>,
    /// The element key an OS drag hovers over: the same highlight an internal
    /// drag paints, without the ghost — the OS draws its own drag image.
    os_hover: Option<String>,
    /// The payload of our own macOS drag session, so a drop back onto this
    /// window keeps the move/copy rule instead of always copying.
    os_drag: Option<Vec<String>>,
    /// A drag that left the window, waiting for the frame that paints without
    /// its ghost before OLE's modal loop takes the pointer over.
    #[cfg(target_os = "windows")]
    pending_os_drag: Option<(Vec<PathBuf>, Option<osdrag::DragPreview>)>,
    /// The window scale, for turning OS drop pixels into window points.
    /// Names gathered by the last full walk, answering the rest of this search
    /// session without touching the disk. Dropped when the box is cleared or the
    /// folder changes, so it cannot outlive what it describes.
    search_cache: Option<std::sync::Arc<search::NameCache>>,
    /// A query typed but not yet walked, and when it becomes worth walking.
    search_pending: Option<(String, Instant)>,
    /// The letters typed so far, for jumping to a name by typing it.
    type_ahead: String,
    type_ahead_at: Instant,
    /// What has been typed into a folder's list, narrowing it by name. The
    /// floating bar shows it; Escape or the last Backspace clears it, and
    /// leaving the folder drops it.
    quick_filter: String,
    /// Ctrl+A selected the bar's text: the next letter replaces it and
    /// Backspace clears it.
    quick_filter_all: bool,
    /// When Backspace last edited the bar, so the presses that empty it do not
    /// run on into going up a level.
    quick_filter_backspace_at: Option<Instant>,
    /// The window size in physical pixels that was last written to settings.
    /// `window_pending` is a size being dragged, which replaces it only once it
    /// has stopped changing.
    window_settled: (u32, u32),
    window_pending: Option<(u32, u32)>,
    window_changed_at: Instant,
    scale: std::cell::Cell<f32>,
    trace_tick: u64,
    thumb_cache: RefCell<HashMap<String, Image>>,
    /// Cut/copy clipboard, the running transfer, its worker channel and cancel.
    clipboard: Option<(Vec<PathBuf>, fileops::Mode)>,
    /// Files a copy or cut put on the clipboard, waiting for the next frame to
    /// reach the system clipboard, where `poll` has the `Tx` that writes it.
    os_clipboard: Option<Vec<PathBuf>>,
    transfer: Option<Transfer>,
    op_rx: Option<std::sync::mpsc::Receiver<OpMsg>>,
    op_cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// The cut sources the in-flight paste consumed, so a different cut made
    /// while it runs is not accidentally cleared from the clipboard.
    op_cut_paths: Option<Vec<PathBuf>>,
    /// Per-type facts for the previewed item, memoised by path: reading a file
    /// for its metadata must not happen on every frame the pane is drawn.
    preview_facts: RefCell<Option<(String, Vec<metadata::Fact>)>>,
    /// Rail places whose list is open, by place index.
    rail_open: Vec<usize>,
    /// The folder scan in flight: its channel, the folder it was asked for, and
    /// the flag that stops it.
    scan_rx: Option<std::sync::mpsc::Receiver<ScanMsg>>,
    scan_want: Option<PathBuf>,
    scan_cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// The Recycle Bin listing being read off the UI thread.
    bin_rx: Option<std::sync::mpsc::Receiver<Vec<fileops::BinItem>>>,
    /// A recent listing, reused when the place is reopened at once.
    bin_cache: Option<(Instant, Vec<fileops::BinItem>)>,
    /// Emptying the bin is irreversible, so the first press only arms it.
    bin_confirm: bool,
    /// How many entries the running scan has reached, for the status bar.
    scan_seen: usize,
    /// The open modal dialog (delete confirm, paste conflict, rename, new folder).
    dialog: Option<Dialog>,
    /// Which of the dialog's buttons the keyboard is on, in drawing order.
    /// Enter and Space press it, the arrows move it.
    dialog_focus: usize,
    /// What Ctrl+Z takes back, newest last, and what Ctrl+Y does again.
    undo: Vec<Undo>,
    redo: Vec<Undo>,
    /// The "Open with" worker's answer for a path: listing applications
    /// touches the disk and, on Linux, runs `xdg-mime`, so it never runs on
    /// the UI thread.
    openwith_rx: Option<std::sync::mpsc::Receiver<(String, openwith::OpenWith)>>,
    /// The apps the "Open with" submenu lists, for the file it was asked about.
    openwith_list: Option<OpenWithList>,
    /// The right-click menu (by where it was opened) whose "Open with"
    /// submenu is showing.
    openwith_sub: Option<(f32, f32)>,
    /// When the submenu closes because the pointer moved to another row. The
    /// delay lets a diagonal path to the submenu cross other rows.
    openwith_close_at: Option<Instant>,
    /// Where the "Open with" row sits, written while the menu is drawn: the
    /// menu's left edge and width, and the row's top.
    openwith_anchor: std::cell::Cell<Option<[f32; 3]>>,
    /// Live search: results stream from a worker into these, replacing the list.
    searching: bool,
    search_hits: Vec<search::Hit>,
    search_matched: usize,
    search_scanned: usize,
    search_elapsed: u64,
    search_truncated: bool,
    search_busy: bool,
    search_query: String,
    search_rx: Option<std::sync::mpsc::Receiver<search::Event>>,
    search_cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// Auto-update: the worker channel, the offered build, and download progress.
    update_rx: Option<std::sync::mpsc::Receiver<UpdateMsg>>,
    update_offer: Option<updates::Offer>,
    update_busy: bool,
    update_progress: Option<(u64, Option<u64>)>,
    update_installing: bool,
    /// Whether to check for updates at launch; persisted so the user can opt out.
    update_check_startup: bool,
    /// True once the first-frame startup check has been considered.
    startup_check_done: bool,
    /// Whether the running check stays quiet (startup) or reports (manual).
    update_silent: bool,
    /// Whether to offer to become the default file manager at launch; persisted.
    prompt_default_manager: bool,
    /// Trigger and window rects in window points, read to anchor and clamp menus.
    rect_new: Live<[f32; 4]>,
    rect_sort: Live<[f32; 4]>,
    rect_view: Live<[f32; 4]>,
    rect_filter: Live<[f32; 4]>,
    rect_more: Live<[f32; 4]>,
    rect_window: Live<[f32; 4]>,
    /// The picker's file type button, for anchoring its list.
    rect_pick_type: Live<[f32; 4]>,
    laid_out_window: std::cell::Cell<[f32; 4]>,
    pending_reveal_path: Option<String>,
    /// Fixture views arrive in the authored order of the reference captures;
    /// only a real directory scan is sorted by the active column.
    keep_order: bool,
    /// Home/This PC report the authored item count, not just the rows drawn.
    count_override: Option<usize>,
    zoom: bool,
    scan_ms: f64,
    /// Home's Recent/Favorites pill pair.
    quick_access_tab: u8,
    /// The drawn scrollbar rides Live bindings so a scroll never re-runs the
    /// view: the viewport reports its offset, the thumb follows in-frame.
    scroll_track: Live<[f32; 4]>,
    scroll_thumb: Live<[f32; 4]>,
    scroll_vis: Live<f32>,
    scroll_max: Live<f32>,
    scroll_off: Live<f32>,
    /// The scroll viewport's drawn rect and offset, for the rubber band: a
    /// drag's local point is the viewport's origin less the scroll offset.
    viewport_rect: Live<[f32; 4]>,
    /// Each marquee-able item's drawn rect in window points, recorded by its
    /// `on_layout`. The index is the visible row, matching `visible`.
    marquee_rects: RefCell<Vec<[f32; 4]>>,
    /// This PC's volumes, and which card is selected. Refreshed on entry and
    /// every few seconds, so a stick plugged in appears on its own.
    volumes: Vec<volumes::Volume>,
    volumes_selected: Option<usize>,
    volumes_at: Instant,
    /// The volume read running on its worker thread, if one is.
    volumes_rx: Option<std::sync::mpsc::Receiver<Vec<volumes::Volume>>>,
    /// Every open tab's saved state, and which one is showing. The showing
    /// tab's live state stays in the flat fields above; this holds the rest.
    tabs: Vec<Tab>,
    active_tab: usize,
    /// A tab being dragged by its handle in the strip, if one is.
    tab_drag: Option<TabDrag>,
    /// Where a tab dragged from another Lyre window would land in this strip.
    incoming_slot: Option<usize>,
    /// This window's key among the process's windows (`multiwin`).
    window_key: String,
    /// The folder the launch's own arguments opened, so the same folder handed
    /// to `on_open_files` for that launch (Linux) does not open twice.
    launch_folder: Option<PathBuf>,
    /// Set when this window is another app's Open, Save or Select Folder
    /// dialog: the picker bar's state. The request itself is in `picker`.
    pick: Option<Pick>,
    /// Linked cloud drives, the add dialog and remote folders.
    cloud: cloudui::CloudState,
}

/// The picker bar: the name box, the file type showing, and a pending
/// "replace it?" question.
struct Pick {
    name: TextEdit,
    /// 0-based index into the request's file types.
    filter: usize,
    /// The box's text as the selection last wrote it, and the paths it stands
    /// for: a search result's name alone would resolve in the wrong folder.
    from_selection: Option<(String, Vec<PathBuf>)>,
    /// A file that exists and was asked about once; a second OK replaces it.
    confirm: Option<PathBuf>,
}

impl Pick {
    fn new(request: &picker::Request) -> Pick {
        let mut name = TextEdit::new(request.file_name.clone());
        // A Save dialog starts in its name box, as Windows' does.
        name.focused = request.mode == picker::Mode::Save;
        name.anchor = 0;
        name.focus = name.text.chars().count();
        Pick { name, filter: picker::first_filter(request), from_selection: None, confirm: None }
    }
}

/// One tab's navigation state: where it is, how it got there, and what it
/// shows. Captured when the tab is left and restored when it is reopened.
#[derive(Clone)]
struct Tab {
    root: PathBuf,
    history: Vec<Spot>,
    forward: Vec<Spot>,
    view: View,
    mode: Mode,
    name: String,
    crumbs: Vec<String>,
    search: String,
    entries: Vec<Entry>,
    scan_ms: f64,
    groups: Vec<(usize, String)>,
    visible: Vec<usize>,
    selected: Vec<usize>,
    focused: Option<usize>,
    anchor: Option<usize>,
    reveal: Option<usize>,
    reveal_at: Option<Instant>,
    marquee: Option<Marquee>,
    count: usize,
    selection_detail: String,
    count_override: Option<usize>,
    keep_order: bool,
    contextual: bool,
    preview: bool,
    quick_access_tab: u8,
    volumes_selected: Option<usize>,
}

/// Snapshot the showing tab's state into a `Tab`.
fn capture_tab(s: &App) -> Tab {
    Tab {
        root: s.root.clone(),
        history: s.history.clone(),
        forward: s.forward.clone(),
        view: s.view,
        mode: s.mode,
        name: s.tab.clone(),
        crumbs: s.crumbs.clone(),
        search: s.search.clone(),
        entries: s.entries.clone(),
        scan_ms: s.scan_ms,
        groups: s.groups.clone(),
        visible: s.visible.clone(),
        selected: s.selected.clone(),
        focused: s.focused,
        anchor: s.anchor,
        reveal: s.reveal,
        reveal_at: s.reveal_at,
        marquee: s.marquee.clone(),
        count: s.count,
        selection_detail: s.selection_detail.clone(),
        count_override: s.count_override,
        keep_order: s.keep_order,
        contextual: s.contextual,
        preview: s.preview,
        quick_access_tab: s.quick_access_tab,
        volumes_selected: s.volumes_selected,
    }
}

/// Put a saved tab's state back into the showing fields.
fn restore_tab(s: &mut App, tab: &Tab) {
    s.root = tab.root.clone();
    s.history = tab.history.clone();
    s.forward = tab.forward.clone();
    s.view = tab.view;
    s.mode = tab.mode;
    s.tab = tab.name.clone();
    s.crumbs = tab.crumbs.clone();
    s.search = tab.search.clone();
    s.entries = tab.entries.clone();
    s.scan_ms = tab.scan_ms;
    s.groups = tab.groups.clone();
    s.visible = tab.visible.clone();
    s.selected = tab.selected.clone();
    s.focused = tab.focused;
    s.anchor = tab.anchor;
    s.reveal = tab.reveal;
    s.reveal_at = tab.reveal_at;
    s.marquee = tab.marquee.clone();
    s.count = tab.count;
    s.selection_detail = tab.selection_detail.clone();
    s.count_override = tab.count_override;
    s.keep_order = tab.keep_order;
    s.contextual = tab.contextual;
    s.preview = tab.preview;
    s.quick_access_tab = tab.quick_access_tab;
    s.volumes_selected = tab.volumes_selected;
}

/// Show a saved tab, saving the one being left first.
fn switch_tab(s: &mut App, index: usize) {
    if index >= s.tabs.len() || index == s.active_tab {
        return;
    }
    // The filter belongs to the folder it was typed in; the tab is saved with
    // its whole listing so it does not come back narrowed with no bar.
    end_quick_filter(s);
    s.tabs[s.active_tab] = capture_tab(s);
    s.active_tab = index;
    let tab = s.tabs[index].clone();
    restore_tab(s, &tab);
    // A search belongs to the tab that started it: its hits are that folder's
    // names, and drawing them under the arriving tab would show the wrong list.
    clear_search(s);
    s.search_edit.text.clear();
    s.search_edit.focused = false;
    close_dialog(s);
    s.pending_refresh = None;
    s.menu = None;
    s.marquee = None;
    s.marquee_rects.borrow_mut().clear();
    s.address_edit = None;
    // A gesture in flight was aimed at the tab being left, so it cannot carry
    // over: a drag released after the switch would paste into the new folder.
    s.drag = None;
    s.drag_press = None;
    s.os_hover = None;
    rescan_restored(s);
}

/// Reset the showing tab's fields to a fresh Quick Access, closing its history.
/// The caller saves or replaces the tab's slot afterwards.
fn reset_tab_quick_access(s: &mut App) {
    s.view = View::QuickAccess;
    // The view, the sort and the details pane are the person's, and a new tab
    // opens the way the others look.
    s.tab = "Quick Access".into();
    s.crumbs = vec!["Quick Access".into()];
    s.search = "Search Quick Access".into();
    s.search_edit.text.clear();
    s.search_edit.focused = false;
    s.contextual = false;
    s.groups.clear();
    clear_search(s);
    close_dialog(s);
    s.pending_refresh = None;
    s.notice.clear();
    s.menu = None;
    s.marquee = None;
    s.marquee_rects.borrow_mut().clear();
    s.history.clear();
    s.forward.clear();
    s.keep_order = true;
    s.count_override = None;
    refresh_recent(s);
}

/// Open a new tab on Quick Access.
fn new_tab(s: &mut App) {
    end_quick_filter(s);
    s.tabs[s.active_tab] = capture_tab(s);
    reset_tab_quick_access(s);
    s.tabs.push(capture_tab(s));
    s.active_tab = s.tabs.len() - 1;
}

/// Close a tab. The last one is reset to Quick Access rather than closing the
/// window.
fn close_tab_at(s: &mut App, index: usize) {
    if index >= s.tabs.len() {
        return;
    }
    end_quick_filter(s);
    if s.tabs.len() <= 1 {
        reset_tab_quick_access(s);
        s.tabs[0] = capture_tab(s);
        return;
    }
    s.tabs.remove(index);
    if index < s.active_tab {
        s.active_tab -= 1;
    } else if s.active_tab >= s.tabs.len() {
        s.active_tab = s.tabs.len() - 1;
    }
    let tab = s.tabs[s.active_tab].clone();
    restore_tab(s, &tab);
    clear_search(s);
    s.search_edit.text.clear();
    s.search_edit.focused = false;
    close_dialog(s);
    s.pending_refresh = None;
    s.menu = None;
    s.address_edit = None;
    s.drag = None;
    s.drag_press = None;
    s.os_hover = None;
    s.marquee = None;
    s.marquee_rects.borrow_mut().clear();
    rescan_restored(s);
}

pub(crate) fn format_size(n: u64) -> String {
    if n < 1024 {
        format!("{n} bytes")
    } else if n < 1024 * 1024 {
        format!("{:.0} KB", n as f64 / 1024.0)
    } else if n < 1024 * 1024 * 1024 {
        format!("{:.1} MB", n as f64 / (1024.0 * 1024.0))
    } else if n < 1024 * 1024 * 1024 * 1024 {
        format!("{:.2} GB", n as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if n < 1024 * 1024 * 1024 * 1024 * 1024 {
        format!("{:.2} TB", n as f64 / (1024.0 * 1024.0 * 1024.0 * 1024.0))
    } else {
        format!("{:.2} PB", n as f64 / (1024.0 * 1024.0 * 1024.0 * 1024.0 * 1024.0))
    }
}

fn format_time(secs: i64) -> String {
    let (y, m, d, h, mm, _) = metadata::local_civil(secs);
    let ampm = if h >= 12 { "PM" } else { "AM" };
    let h12 = if h % 12 == 0 { 12 } else { h % 12 };
    format!("{m}/{d}/{y}  {h12}:{mm:02} {ampm}")
}

/// Scan a folder with nothing able to stop it. Used where there is nobody to
/// cancel: the first frame, and the watcher's own rescan.
pub(crate) fn scan(path: &Path) -> (Vec<Entry>, f64) {
    scan_until(path, &std::sync::atomic::AtomicBool::new(false), |_| {})
}

/// A folder reached through a link is a folder here, which is what Explorer
/// lists and what opening it must do.
fn entry_is_dir(path: &Path, meta: &fs::Metadata) -> bool {
    if meta.is_dir() {
        return true;
    }
    if !meta.file_type().is_symlink() {
        return false;
    }
    #[cfg(windows)]
    {
        // Windows marks a folder link — a junction, or a symlink to a folder —
        // as both a reparse point and a directory, and the directory bit is
        // what Explorer draws and opens by. It is still set when the target has
        // gone, which is how a link that leads nowhere is shown as the folder
        // it was. The standard library leaves `is_dir()` false for it because
        // it treats a reparse point as a link, so as a file it sorted with the
        // files, drew a file's blank icon, and was handed to the shell, which
        // started a second Lyre window on the folder instead of opening it.
        use std::os::windows::fs::MetadataExt;
        // The entry's own attributes answer, so its target is never asked.
        let _ = path;
        meta.file_attributes() & 0x10 != 0
    }
    #[cfg(not(windows))]
    {
        // A Unix symlink carries no such bit, so ask where it points. One whose
        // target has gone is not a folder.
        fs::metadata(path).is_ok_and(|target| target.is_dir())
    }
}

/// What a link leads to, when the link itself cannot be listed.
///
/// Windows marks the legacy `Documents\My Videos`, `My Music` and `My Pictures`
/// links with a deny on reading through them, so the link can be listed in the
/// folder that holds it but its contents cannot be. What such a link means is
/// the folder it names, which is read normally, so that is what opens. A link
/// that can be read is opened where it is, and anything that is not a link is
/// left alone.
fn link_target_to_read(path: &Path) -> Option<PathBuf> {
    let is_link = fs::symlink_metadata(path)
        .is_ok_and(|meta| meta.file_type().is_symlink());
    if !is_link {
        return None;
    }
    let mut at = path.to_path_buf();
    // A link to a link is followed to the end, bounded so a pair that point at
    // each other cannot spin.
    for _ in 0..8 {
        if fs::read_dir(&at).is_ok() {
            return (at != path).then_some(at);
        }
        let next = fs::read_link(&at).ok()?;
        // A junction stores its target as a device path, `\??\C:\...`, which is
        // not a path anything else here can use.
        let text = next.to_string_lossy();
        at = match text.strip_prefix(r"\??\") {
            Some(rest) => PathBuf::from(rest),
            None => next,
        };
    }
    None
}

/// Scan a folder, giving up when `cancel` is set and reporting how many items
/// have been read so far. A folder of many thousand entries takes long enough
/// that the window must not sit and wait for it.
pub(crate) fn scan_until(
    path: &Path,
    cancel: &std::sync::atomic::AtomicBool,
    mut progress: impl FnMut(usize),
) -> (Vec<Entry>, f64) {
    use std::sync::atomic::Ordering;

    let start = Instant::now();
    let mut entries = Vec::new();
    if let Ok(reader) = fs::read_dir(path) {
        for item in reader.flatten() {
            // Checked per entry, so a cancelled read stops where it is rather
            // than at the end of the folder.
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let name = item.file_name().to_string_lossy().into_owned();
            let path = item.path();
            let Ok(meta) = item.metadata() else { continue };
            let is_dir = entry_is_dir(&path, &meta);
            let modified_at = meta.modified().ok().and_then(metadata::system_time_to_secs);
            let modified = modified_at.map(format_time).unwrap_or_default();
            let kind = classify(&name, is_dir);
            let (hidden, system) = {
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    let attrs = meta.file_attributes();
                    (attrs & 0x2 != 0, attrs & 0x4 != 0)
                }
                #[cfg(not(windows))]
                {
                    (name.starts_with('.'), false)
                }
            };
            entries.push(Entry {
                name: name.clone(),
                path: path.to_string_lossy().into_owned(),
                is_dir,
                size: if is_dir { 0 } else { meta.len() },
                modified,
                modified_at,
                type_label: type_label_for(&name, is_dir, kind),
                kind,
                hidden,
                system,
                fixture: false,
                fixture_size: String::new(),
            });
            // Rare enough not to matter per entry, often enough that a slow
            // folder visibly counts up.
            if entries.len() % 256 == 0 {
                progress(entries.len());
            }
        }
    }
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    (entries, start.elapsed().as_secs_f64() * 1000.0)
}

impl Entry {
    fn size_label(&self) -> String {
        if self.is_dir {
            String::new()
        } else if self.fixture {
            self.fixture_size.clone()
        } else {
            format_size(self.size)
        }
    }
}

fn make_entry(name: &str, modified: &str, type_label: &str, size: &str, kind: Kind) -> Entry {
    Entry {
        name: name.to_string(),
        path: name.to_string(),
        is_dir: kind == Kind::Folder,
        size: 0,
        modified: modified.to_string(),
        modified_at: None,
        type_label: type_label.to_string(),
        kind,
        hidden: false,
        system: false,
        fixture: true,
        fixture_size: size.to_string(),
    }
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

/// Whether two paths name the same folder as far as a place is concerned.
///
/// A trailing separator, and on Windows letter case, do not make a second
/// place. Only the components are compared, so this is a string test and never
/// touches the disk: the rail runs it for every row it draws.
fn same_path(a: &Path, b: &Path) -> bool {
    let mut left = a.components();
    let mut right = b.components();
    loop {
        match (left.next(), right.next()) {
            (None, None) => return true,
            (Some(x), Some(y)) => {
                let (x, y) = (x.as_os_str(), y.as_os_str());
                let equal = if cfg!(windows) {
                    x.to_string_lossy().eq_ignore_ascii_case(&y.to_string_lossy())
                } else {
                    x == y
                };
                if !equal {
                    return false;
                }
            }
            _ => return false,
        }
    }
}

/// The same test for paths held as strings, as the favorites and pins are.
fn same_text_path(a: &str, b: &str) -> bool {
    same_path(Path::new(a), Path::new(b))
}

/// The place a view and root are showing. This is the only thing that decides
/// which rail row is selected.
fn place_of(view: View, root: &Path) -> Place {
    match view {
        View::QuickAccess => Place::QuickAccess,
        View::ThisPc => Place::ThisPc,
        View::Gallery => Place::Gallery,
        View::RecycleBin => Place::RecycleBin,
        View::Cloud | View::Remote => Place::Cloud,
        View::Files => {
            let Some(home) = home_dir() else { return Place::Folder };
            if same_path(root, &home) {
                return Place::Home;
            }
            // The place claims the folder the platform says it is, not the one
            // with its English name: a Desktop moved to OneDrive is still Desktop.
            for (place, name) in PLACE_FOLDERS {
                if known::folder(&home, name).is_some_and(|path| same_path(root, &path)) {
                    return place;
                }
            }
            Place::Folder
        }
    }
}

fn place_path(index: usize) -> Option<PathBuf> {
    let home = home_dir()?;
    if index == Place::Home.index() {
        return Some(home);
    }
    let (_, name) = PLACE_FOLDERS.iter().find(|(place, _)| place.index() == index)?;
    known::folder(&home, name)
}

/// Details/List row height: Compact view tightens the rows Explorer-style.
fn row_h(s: &App) -> f32 {
    if s.compact { 22.0 } else { ROW_H }
}

fn mode_to_u8(m: Mode) -> u8 {
    match m {
        Mode::Details => 0,
        Mode::List => 1,
        Mode::Tiles => 2,
        Mode::Grid => 3,
    }
}

fn u8_to_mode(v: u8) -> Mode {
    match v {
        1 => Mode::List,
        2 => Mode::Tiles,
        3 => Mode::Grid,
        _ => Mode::Details,
    }
}

fn filter_to_u8(f: Filter) -> u8 {
    match f {
        Filter::All => 0,
        Filter::Folders => 1,
        Filter::Documents => 2,
        Filter::Images => 3,
        Filter::Video => 4,
        Filter::Audio => 5,
        Filter::Archives => 6,
        Filter::Code => 7,
    }
}

fn u8_to_filter(v: u8) -> Filter {
    match v {
        1 => Filter::Folders,
        2 => Filter::Documents,
        3 => Filter::Images,
        4 => Filter::Video,
        5 => Filter::Audio,
        6 => Filter::Archives,
        7 => Filter::Code,
        _ => Filter::All,
    }
}

/// The display name of a favorite or pinned path: its last component.
fn path_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| path.to_string())
}

const PREFS_ID: &str = "lyre-rune";

/// Restore the view state and collections saved by a previous run.
fn load_prefs(s: &mut App) {
    load_prefs_from(s, PREFS_ID);
}

/// Carry over the favorites and pins the 0.2 application saved.
///
/// An update from 0.2 replaced the webview with a native window, and the
/// settings store with it: 0.2's lists lived in the webview's local storage and
/// this build's live in `prefs.json`, so the first launch after the update found
/// nothing, started empty, and saved that over the lists the person had. This
/// reads the old store once, at launch, and writes what it finds into the new
/// one before any window opens.
///
/// Lists this build already has are never touched, so someone who went on to
/// rebuild them after the update does not have a stale set merged in, and the
/// store is marked as read either way so it is never read twice.
fn import_legacy_library() {
    let mut prefs = rune::prefs::Prefs::open(PREFS_ID);
    if prefs.get::<bool>("legacy_import").unwrap_or(false) {
        return;
    }
    let _ = prefs.set("legacy_import", &true);
    let has_paths =
        |key: &str| prefs.get::<Vec<String>>(key).is_some_and(|list| !list.is_empty());
    let has_hidden = prefs
        .get::<Vec<usize>>("hidden_places")
        .is_some_and(|places| !places.is_empty());
    if has_paths("favorites") || has_paths("pinned") || has_hidden {
        return;
    }
    let Some(library) = legacy::read() else { return };
    let _ = prefs.set("favorites", &unique_paths(library.favorites));
    let _ = prefs.set("pinned", &unique_paths(library.pins));
    // The old store named the built-in rows by path; this build names them by
    // rail index, which is what a hidden row is remembered as. A path that is
    // not one of the built-in places is not a rail row at all, so it is dropped.
    let hidden: Vec<usize> = library
        .hidden
        .iter()
        .filter_map(|path| {
            let place = place_of(View::Files, Path::new(path));
            PLACE_FOLDERS.iter().any(|(known, _)| *known == place).then(|| place.index())
        })
        .collect();
    if !hidden.is_empty() {
        let _ = prefs.set("hidden_places", &hidden);
    }
}

/// The same restore against a named store, so a test can round-trip without
/// touching the settings a person actually uses.
fn load_prefs_from(s: &mut App, id: &str) {
    let prefs = rune::prefs::Prefs::open(id);
    (s.cloud.accounts, s.cloud.clients) = cloud::load_accounts(&prefs);
    s.cloud.syncs = prefs.get("cloud_syncs").unwrap_or_default();
    let mut stored_dark = None;
    if let Some((sort, sort_desc, preview, mode, compact, filter, group, nav, hidden, dark)) =
        prefs.get::<(u8, bool, bool, u8, bool, u8, bool, bool, bool, bool)>("settings")
    {
        s.sort = sort.min(3);
        s.sort_desc = sort_desc;
        s.preview = preview;
        s.mode = u8_to_mode(mode);
        s.compact = compact;
        s.filter = u8_to_filter(filter);
        s.group_by_date = group;
        s.nav_open = nav;
        s.show_hidden = hidden;
        s.dark = dark;
        stored_dark = Some(dark);
    }
    // The custom appearance, loaded before the theme so a Custom choice can
    // resolve its base instead of asking the desktop.
    if let Some(v) = prefs.get::<String>("custom_accent")
        && let Some(color) = rune::color::hex(&v)
    {
        s.custom.accent = color.alpha(1.0);
    }
    if let Some(v) = prefs.get::<bool>("custom_dark") {
        s.custom.dark = v;
    }
    if let Some(v) = prefs.get::<f32>("surface_tint") {
        s.custom.surface_tint = v;
    }
    if let Some(v) = prefs.get::<f32>("panel_opacity") {
        s.custom.panel_opacity = v;
    } else if prefs.get::<bool>("fx_translucent") == Some(false) {
        // Backwards compatibility for pre-slider boolean toggle.
        s.custom.panel_opacity = 1.0;
    }
    if let Some(v) = prefs.get::<f32>("blur_radius") {
        s.custom.blur_radius = v;
    }
    if let Some(v) = prefs.get::<String>("backdrop") {
        s.custom.backdrop = theme::BackdropStyle::from_str(&v);
    }
    if let Some(v) = prefs.get::<String>("corners") {
        s.custom.corners = theme::CornerStyle::from_str(&v);
    }
    if let Some(v) = prefs.get::<bool>("fx_enabled") {
        s.custom.fx_enabled = v;
    }
    if let Some(v) = prefs.get::<bool>("fx_frosted") {
        s.custom.fx_frosted = v;
    }
    if let Some(v) = prefs.get::<bool>("fx_shadows") {
        s.custom.fx_shadows = v;
    }
    if let Some(v) = prefs.get::<bool>("fx_borders") {
        s.custom.fx_borders = v;
    }
    s.custom = s.custom.clamped();
    // The appearance preference. A save from before it existed carries only the
    // old boolean, which is taken as the choice it was.
    match prefs.get::<u8>("theme") {
        Some(stored) => {
            s.theme = theme::Theme::from_u8(stored);
            s.dark = if s.theme == theme::Theme::Custom {
                s.custom.dark
            } else {
                s.theme.is_dark()
            };
        }
        None => {
            if let Some(dark) = stored_dark {
                s.theme = if dark { theme::Theme::Dark } else { theme::Theme::Light };
                s.dark = dark;
            } else {
                s.theme = theme::Theme::System;
                s.dark = s.theme.is_dark();
            }
        }
    }
    if let Some(f) = prefs.get::<Vec<String>>("favorites") {
        s.favorites = unique_paths(f);
    }
    if let Some(r) = prefs.get::<Vec<String>>("recent") {
        s.recent = unique_paths(r);
    }
    if let Some(p) = prefs.get::<Vec<String>>("pinned") {
        s.pinned = unique_paths(p);
    }
    if let Some(m) = prefs.get::<Vec<String>>("menu_hidden") {
        s.menu_hidden = m;
    }
    if let Some(m) = prefs.get::<Vec<String>>("menu_shown") {
        s.menu_shown = migrate_menu_shown(m);
    }
    // Reading Windows' menu stays allowed once allowed: re-asking on every
    // launch would make the switch meaningless. Someone who had allowed a
    // single extension under the old per-extension switch had said yes to it.
    if let Some(on) = prefs.get::<bool>("shell_menu") {
        s.shell_menu = on;
    } else if prefs
        .get::<Vec<String>>("handler_loaded")
        .is_some_and(|allowed| !allowed.is_empty())
    {
        s.shell_menu = true;
    }
    if let Some(h) = prefs.get::<Vec<usize>>("hidden_places") {
        s.hidden_places = h;
    }
    if let Some(v) = prefs.get::<bool>("update_check_startup") {
        s.update_check_startup = v;
    }
    if let Some(v) = prefs.get::<bool>("prompt_default_manager") {
        s.prompt_default_manager = v;
    }
    if let Some(v) = prefs.get::<bool>("show_protected") {
        s.show_protected = v;
    }
    if let Some(v) = prefs.get::<bool>("show_extensions") {
        s.show_extensions = v;
    }
    if let Some(w) = prefs.get::<[f32; 4]>("col_w") {
        s.col_w = w;
    }
    if let Some(w) = prefs.get::<f32>("rail_w") {
        s.rail_w = w.clamp(120.0, 400.0);
    }
    // The size the window was last left at, restored below when it opens.
    if let Some(size) = prefs.get::<(u32, u32)>("window_size") {
        s.window_settled = size;
    }
    mark_prefs_saved(s, id);
}

/// Write the whole view state and collections; poll calls this once per change.
fn persist(s: &App) {
    persist_to(s, PREFS_ID);
}

/// The same save against a named store, for tests.
///
/// Only what this window changed is written. Every window of Lyre, an installed
/// copy and a development build alike, shares one store, and each holds the
/// settings it read at launch: writing all of them put back an old menu
/// customization, or old pins, whenever another window saved anything at all.
fn persist_to(s: &App, id: &str) {
    let mut prefs = rune::prefs::Prefs::open(id);
    let mut known = s.prefs_saved.borrow_mut();
    // Another store than the one read gets everything.
    if known.0 != id {
        *known = (id.to_string(), std::collections::BTreeMap::new());
    }
    let saved = &mut known.1;
    store_prefs(s, &mut |key, value| {
        if saved.get(key) != Some(&value) {
            let _ = prefs.set(key, &value);
            saved.insert(key.to_string(), value);
        }
    });
    // Lyre-only "Open with" defaults, which older builds kept per extension on
    // Windows, are gone: the system's own default wins.
    let _ = prefs.remove("openwith_defaults");
}

/// Remember the settings as this window has them, so a save writes only what
/// changes from here on.
fn mark_prefs_saved(s: &App, id: &str) {
    let mut saved = std::collections::BTreeMap::new();
    store_prefs(s, &mut |key, value| {
        saved.insert(key.to_string(), value);
    });
    *s.prefs_saved.borrow_mut() = (id.to_string(), saved);
}

/// Every saved setting, handed to `put` by key.
fn store_prefs(s: &App, put: &mut dyn FnMut(&str, serde_json::Value)) {
    fn json<T: serde::Serialize + ?Sized>(value: &T) -> serde_json::Value {
        serde_json::to_value(value).unwrap_or_default()
    }
    let settings = (
        s.sort,
        s.sort_desc,
        s.preview,
        mode_to_u8(s.mode),
        s.compact,
        filter_to_u8(s.filter),
        s.group_by_date,
        s.nav_open,
        s.show_hidden,
        s.dark,
    );
    put("settings", json(&settings));
    put("theme", json(&s.theme.to_u8()));
    let custom = s.custom.clamped();
    put("custom_accent", json(&custom.accent_hex()));
    put("custom_dark", json(&custom.dark));
    put("surface_tint", json(&custom.surface_tint));
    put("panel_opacity", json(&custom.panel_opacity));
    put("blur_radius", json(&custom.blur_radius));
    put("backdrop", json(&custom.backdrop.as_str()));
    put("corners", json(&custom.corners.as_str()));
    put("fx_enabled", json(&custom.fx_enabled));
    put("fx_frosted", json(&custom.fx_frosted));
    put("fx_shadows", json(&custom.fx_shadows));
    put("fx_borders", json(&custom.fx_borders));
    put("window_size", json(&s.window_settled));
    put("favorites", json(&s.favorites));
    put("recent", json(&s.recent));
    put("pinned", json(&s.pinned));
    put("menu_hidden", json(&s.menu_hidden));
    put("menu_shown", json(&s.menu_shown));
    put("shell_menu", json(&s.shell_menu));
    put("hidden_places", json(&s.hidden_places));
    put("update_check_startup", json(&s.update_check_startup));
    put("prompt_default_manager", json(&s.prompt_default_manager));
    put("show_protected", json(&s.show_protected));
    put("show_extensions", json(&s.show_extensions));
    put("col_w", json(&s.col_w));
    put("rail_w", json(&s.rail_w));
    for (key, value) in cloud::accounts_prefs(&s.cloud.accounts, &s.cloud.clients) {
        put(key, value);
    }
    put("cloud_syncs", json(&s.cloud.syncs));
}

/// A cheap fingerprint of everything persisted, so poll saves only on change.
fn prefs_signature(s: &App) -> String {
    let custom = s.custom.clamped();
    format!(
        "{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{}|{}|{}|{}|{:?}|{}|{}|{:?}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
        s.sort,
        s.sort_desc,
        s.preview,
        mode_to_u8(s.mode),
        s.compact,
        filter_to_u8(s.filter),
        s.group_by_date,
        s.nav_open,
        s.show_hidden,
        s.dark,
        s.favorites,
        s.recent,
        s.pinned,
        s.menu_hidden,
        s.menu_shown,
        s.shell_menu,
        s.hidden_places,
        s.update_check_startup,
        s.prompt_default_manager,
        s.show_protected,
        s.show_extensions,
        s.col_w,
        s.rail_w,
        s.theme.to_u8(),
        s.window_settled,
        custom.accent_hex(),
        custom.dark,
        custom.surface_tint.to_bits(),
        custom.panel_opacity.to_bits(),
        custom.blur_radius.to_bits(),
        custom.backdrop.as_str(),
        custom.corners.as_str(),
        custom.fx_enabled,
        custom.fx_frosted,
        custom.fx_shadows,
        custom.fx_borders,
    ) + &format!("|{:?}|{:?}|{:?}", s.cloud.accounts, s.cloud.clients, s.cloud.syncs)
}

fn is_favorite(s: &App, path: &str) -> bool {
    s.favorites.iter().any(|p| same_text_path(p, path))
}

fn is_pinned(s: &App, path: &str) -> bool {
    s.pinned.iter().any(|p| same_text_path(p, path))
}

fn toggle_favorite(s: &mut App, path: &str) {
    if let Some(i) = s.favorites.iter().position(|p| same_text_path(p, path)) {
        s.favorites.remove(i);
    } else if !path.is_empty() {
        s.favorites.push(path.to_string());
    }
}

/// Remember a file the user opened, most recent first, capped so the list
/// cannot grow without bound.
fn record_recent(s: &mut App, path: &str) {
    if path.is_empty() {
        return;
    }
    s.recent.retain(|p| p != path);
    s.recent.insert(0, path.to_string());
    s.recent.truncate(50);
}

/// Rebuild the Recent rows from the remembered paths, dropping any that have
/// since disappeared.
fn remap_selection_by_path(s: &mut App, selected: &[String], focused: Option<&str>, anchor: Option<&str>) {
    let index_of = |p: &str| s.entries.iter().position(|e| e.path == p);
    s.selected = selected.iter().filter_map(|p| index_of(p)).collect();
    s.focused = focused.and_then(index_of);
    s.anchor = anchor.and_then(index_of);
    update_selection_detail(s);
}

fn refresh_recent(s: &mut App) {
    let path_of = |i: usize| s.entries.get(i).map(|e| e.path.clone());
    let sel_paths: Vec<String> = s.selected.iter().filter_map(|&i| path_of(i)).collect();
    let foc_path = s.focused.and_then(path_of);
    let anc_path = s.anchor.and_then(path_of);
    let mut entries = Vec::new();
    for path in s.recent.clone() {
        let Ok(meta) = fs::metadata(&path) else { continue };
        if meta.is_dir() {
            continue;
        }
        let name = Path::new(&path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.clone());
        let kind = classify(&name, false);
        let type_label = type_label_for(&name, false, kind);
        let modified_at = meta.modified().ok().and_then(metadata::system_time_to_secs);
        let modified = modified_at.map(format_time).unwrap_or_default();
        entries.push(Entry {
            name,
            path,
            is_dir: false,
            size: meta.len(),
            modified,
            modified_at,
            type_label,
            kind,
            hidden: false,
            system: false,
            fixture: false,
            fixture_size: String::new(),
        });
    }
    s.count = entries.len();
    s.entries = entries;
    s.visible = (0..s.entries.len()).collect();
    s.marquee_rects.borrow_mut().clear();
    if s.view == View::QuickAccess && s.quick_access_tab == 0 {
        remap_selection_by_path(s, &sel_paths, foc_path.as_deref(), anc_path.as_deref());
    } else {
        clear_selection(s);
    }
}

fn toggle_pin(s: &mut App, path: &str) {
    if let Some(i) = s.pinned.iter().position(|p| same_text_path(p, path)) {
        s.pinned.remove(i);
    } else if !path.is_empty() {
        s.pinned.push(path.to_string());
    }
}

/// Drop repeats of the same folder from a restored list, keeping the first.
///
/// A pin saved twice, once with a trailing separator or in another case, would
/// otherwise draw two rows for one folder that both look selected.
fn unique_paths(paths: Vec<String>) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for path in paths {
        if !path.is_empty() && !kept.iter().any(|other| same_text_path(other, &path)) {
            kept.push(path);
        }
    }
    kept
}

/// The OS backdrop material active for the current theme and effects flags.
fn active_backdrop(s: &App) -> theme::BackdropStyle {
    if s.theme == theme::Theme::Custom && s.custom.fx_enabled {
        s.custom.backdrop
    } else {
        theme::BackdropStyle::Opaque
    }
}

/// Apply the OS window backdrop whenever theme, dark base, or backdrop style changes.
fn sync_backdrop(s: &mut App) {
    let next = (active_backdrop(s), s.dark);
    if s.applied_backdrop != Some(next) {
        s.applied_backdrop = Some(next);
        frame::apply_backdrop(next.0, next.1);
    }
}

/// Read startup theme/backdrop preferences before `WindowOptions` is constructed.
fn startup_backdrop_prefs() -> (bool, theme::BackdropStyle, bool) {
    let prefs = rune::prefs::Prefs::open(PREFS_ID);
    let stored_dark = prefs
        .get::<(u8, bool, bool, u8, bool, u8, bool, bool, bool, bool)>("settings")
        .map(|s| s.9);
    let theme = match prefs.get::<u8>("theme") {
        Some(v) => theme::Theme::from_u8(v),
        None => match stored_dark {
            Some(true) => theme::Theme::Dark,
            Some(false) => theme::Theme::Light,
            None => theme::Theme::System,
        },
    };
    let custom_dark = prefs.get::<bool>("custom_dark").unwrap_or(true);
    let dark = if theme == theme::Theme::Custom {
        custom_dark
    } else {
        theme.is_dark()
    };
    let fx_enabled = prefs.get::<bool>("fx_enabled").unwrap_or(true);
    let backdrop = prefs
        .get::<String>("backdrop")
        .map(|s| theme::BackdropStyle::from_str(&s))
        .unwrap_or(theme::BackdropStyle::Opaque);
    let active = if theme == theme::Theme::Custom && fx_enabled {
        backdrop
    } else {
        theme::BackdropStyle::Opaque
    };
    (active != theme::BackdropStyle::Opaque, active, dark)
}

/// Open the Custom appearance panel without clobbering the saved custom dark/light base.
fn open_custom_panel(s: &mut App) {
    s.custom_hex.text = s.custom.accent_hex();
    s.custom_hex_invalid = false;
    s.custom_open = true;
    set_theme(s, theme::Theme::Custom);
}

/// Change the appearance choice, resolving it now so the next frame draws the
/// right one.
fn set_theme(s: &mut App, theme: theme::Theme) {
    s.theme = theme;
    s.dark = if theme == theme::Theme::Custom {
        s.custom.dark
    } else {
        theme.is_dark()
    };
    s.theme_at = Instant::now();
    sync_backdrop(s);
}

/// Whether a context-menu item survives the person's customize choices. Lyre's
/// own items start on; Windows' and other programs' items start off and are turned on one
/// at a time, so installing software never silently changes a right-click.
fn item_shown(s: &App, id: &str, default_on: bool) -> bool {
    if s.menu_hidden.iter().any(|x| x == id) {
        false
    } else if s.menu_shown.iter().any(|x| x == id) {
        true
    } else {
        default_on
    }
}

fn menu_visible(s: &App, id: &str) -> bool {
    item_shown(s, id, true)
}

/// Toggle a customize choice: default-on items go into menu_hidden, default-off
/// shell verbs into menu_shown.
fn toggle_menu_item(s: &mut App, id: &str, default_on: bool) {
    let shown = item_shown(s, id, default_on);
    if default_on {
        if shown {
            s.menu_hidden.push(id.to_string());
        } else {
            s.menu_hidden.retain(|x| x != id);
        }
    } else if shown {
        s.menu_shown.retain(|x| x != id);
    } else {
        s.menu_shown.push(id.to_string());
    }
}

/// Whether an entry passes the hidden/protected toggles. Protected OS files
/// (hidden and system, a Windows notion) need both switches; ordinary hidden
/// items need only the hidden one.
fn entry_visible(s: &App, e: &Entry) -> bool {
    if e.hidden && e.system {
        s.show_hidden && s.show_protected
    } else if e.hidden {
        s.show_hidden
    } else {
        true
    }
}

/// The list stays virtualised: this only holds indices, never built rows.
fn refresh_visible(s: &mut App) {
    let q = s.search_edit.text.to_lowercase();
    let quick = quick_filter_needle(s);
    let mut order: Vec<usize> = (0..s.entries.len())
        .filter(|&i| {
            let e = &s.entries[i];
            (q.is_empty() || e.name.to_lowercase().contains(&q))
                && (quick.is_empty() || name_match(&e.name, &quick).is_some())
                && entry_visible(s, e)
                && s.filter.matches(e)
                && pick_shows(s, e)
        })
        .collect();
    if !s.keep_order {
        // Folders always lead, whatever the column or direction; the key orders
        // entries within the folder and file groups.
        order.sort_by(|&a, &b| {
            let ea = &s.entries[a];
            let eb = &s.entries[b];
            let base = match s.sort {
                // The timestamp, not the text that shows it: "4/30/2026" and
                // "10/20/2026" compare the wrong way round as strings, which
                // made this sort look random. An entry with no timestamp goes
                // last rather than first.
                1 => match (ea.modified_at, eb.modified_at) {
                    (Some(a), Some(b)) => a.cmp(&b),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => std::cmp::Ordering::Equal,
                },
                2 => ea.type_label.cmp(&eb.type_label),
                3 => ea.size.cmp(&eb.size),
                _ => ea.name.to_lowercase().cmp(&eb.name.to_lowercase()),
            };
            eb.is_dir
                .cmp(&ea.is_dir)
                .then_with(|| if s.sort_desc { base.reverse() } else { base })
        });
    }
    // Grouping: fixtures keep their authored blocks; a real folder groups by the
    // day each entry was modified when asked, sorting by date so days stay whole.
    if s.keep_order {
        // authored groups already set by the fixture
    } else if s.group_by_date && matches!(s.view, View::Files | View::Remote) {
        let day_key = |e: &Entry| -> String {
            if let Some(secs) = e.modified_at {
                metadata::format_local_date(secs)
            } else {
                let tok = e.modified.split_whitespace().next().unwrap_or("");
                if tok.is_empty() {
                    "Unknown date".to_string()
                } else {
                    tok.to_string()
                }
            }
        };
        // Newest day first so same-day folders and files share one group header
        // (folders still lead within a day), and undated entries sit together
        // at the end under "Unknown date".
        order.sort_by(|&a, &b| {
            let ea = &s.entries[a];
            let eb = &s.entries[b];
            match (ea.modified_at, eb.modified_at) {
                (Some(sa), Some(sb)) => {
                    let da = metadata::format_local_date(sa);
                    let db = metadata::format_local_date(sb);
                    db.cmp(&da)
                        .then_with(|| eb.is_dir.cmp(&ea.is_dir))
                        .then_with(|| sb.cmp(&sa))
                        .then_with(|| ea.name.to_lowercase().cmp(&eb.name.to_lowercase()))
                }
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => eb
                    .is_dir
                    .cmp(&ea.is_dir)
                    .then_with(|| ea.name.to_lowercase().cmp(&eb.name.to_lowercase())),
            }
        });
        let mut groups: Vec<(usize, String)> = Vec::new();
        let mut last: Option<String> = None;
        for (i, &ei) in order.iter().enumerate() {
            let day = day_key(&s.entries[ei]);
            if last.as_ref() != Some(&day) {
                groups.push((i, day.clone()));
                last = Some(day);
            }
        }
        s.groups = groups;
    } else {
        s.groups.clear();
    }
    s.count = s.count_override.unwrap_or(order.len());
    s.visible = order;
}

fn is_headless() -> bool {
    std::env::args().any(|a| a == "--snap" || a == "--scene")
}

/// Rune calls this before each frame. Search edits land in `TextEdit` through
/// `on_edit`, which only binds the field, so the row order is recomputed here.
fn poll(s: &mut App, _t: f64, tx: &mut Tx) -> bool {
    // Copied or cut files go on the system clipboard as well, so a paste in
    // another app (Explorer, a chat, a mail) takes the files themselves.
    if let Some(files) = s.os_clipboard.take() {
        tx.copy_rich(rune::ClipboardContent::default().with_files(files));
    }
    // The gesture left the window last frame, which drew no ghost; now carry it
    // into an OS drag. The handoff is posted to the window's message pump, not
    // run here: inside this callback winit buffers every redraw, and OLE's
    // modal loop would freeze the window for the whole drag.
    #[cfg(target_os = "windows")]
    if let Some((paths, preview)) = s.pending_os_drag.take() {
        if let Some(hwnd) = frame::hwnd() {
            osdrag::set_sender(s.osdrop_tx.clone());
            osdrag::win::request_start(hwnd, paths, preview);
        } else {
            s.os_drag = None;
        }
    }
    // The mouse's side buttons walk the same history as Alt+Left and Alt+Right.
    // `poll` runs before the frame is drawn, so the change is on screen already,
    // as long as it is reported below: a step onto a page starts no scan, so
    // nothing else would mark the frame.
    let stepped = match frame::take_side_button() {
        Some(1) => go_back(s),
        Some(2) => go_forward(s),
        _ => false,
    };
    // A middle press closes the tab under it, as in a browser. Rune has no
    // handler for the middle button, so the window catches the press and this
    // finds what it landed on.
    let mut tab_closed = false;
    if let Some((x, y)) = frame::take_middle_press() {
        let (x, y) = (x / s.scale.get(), y / s.scale.get());
        let closed = std::rc::Rc::new(std::cell::Cell::new(false));
        let closed_by_press = closed.clone();
        tx.element_at(x, y, move |s: &mut App, picked, _tx: &mut Tx| {
            if let Some(path) = picked.map(|p| p.path().to_string()) {
                closed_by_press.set(close_tab_at_path(s, &path));
            }
        });
        tab_closed = closed.get();
    }
    // Remember the window's size, but only once a resize has stopped. Rune has no
    // resize event, so it is sampled here; writing the settings on every frame of
    // a drag would be wasteful, and nothing else would wake the window after the
    // last frame of it, hence the delayed wake.
    let mut window_resized = false;
    if let Some(size) = frame::content_size() {
        let scale = s.scale.get().max(1.0);
        let lw = size.0 as f32 / scale;
        let lh = size.1 as f32 / scale;
        let cur = s.rect_window.get();
        if (cur[2] - lw).abs() > 0.5 || (cur[3] - lh).abs() > 0.5 {
            s.rect_window.set([cur[0], cur[1], lw, lh]);
            window_resized = true;
        }
        if size != s.window_settled {
            if s.window_pending != Some(size) {
                s.window_pending = Some(size);
                s.window_changed_at = Instant::now();
                tx.wake_after(std::time::Duration::from_millis(500));
            } else if s.window_changed_at.elapsed() >= std::time::Duration::from_millis(400) {
                s.window_settled = size;
                s.window_pending = None;
            }
        } else {
            s.window_pending = None;
        }
    } else {
        s.window_pending = None;
    }
    if s.rect_window.get() != s.laid_out_window.get() {
        window_resized = true;
    }
    let headless = is_headless();
    if !headless {
        let sig = prefs_signature(s);
        if sig != s.prefs_sig {
            persist(s);
            s.prefs_sig = sig;
            multiwin::prefs_saved(&s.window_key);
        }
    }
    // Once at launch, unless this is a headless scene render: check quietly for
    // a newer build, and offer to take over folder opening until the person
    // accepts or declines for good. The window is already up; the check is
    // off-thread and the offer only appears where it is actually possible.
    if !s.startup_check_done {
        s.startup_check_done = true;
        // A picker answers one app and ends: no update offer, no default prompt.
        if !headless && s.pick.is_none() {
            std::thread::spawn(defaultmanager::ensure_dialogs);
            if s.update_check_startup {
                start_update_check(s, true);
            }
            if s.prompt_default_manager {
                let ms = defaultmanager::state();
                if !ms.is_default && ms.unsupported.is_none() {
                    open_dialog(s, Dialog::DefaultManager);
                }
            }
        }
    }
    // A step taken from the side buttons is a change the view reads, and a step
    // back to a page starts no scan whose answer would mark the frame otherwise.
    let mut changed = drain_op(s) || stepped || tab_closed || window_resized;
    // Keep frames coming while a transfer runs so its progress drains promptly.
    if s.transfer.is_some() {
        tx.wake_after(std::time::Duration::from_millis(33));
    }
    changed |= drain_icons(s);
    if s.icons_pending.get() > 0 {
        tx.wake_after(std::time::Duration::from_millis(16));
    }
    // Shift flips a held drag between move and copy even while the pointer
    // rests, as the old app's key listeners did.
    if s.drag.is_some() {
        let shift = tx.mods().shift;
        let (paths, target) = {
            let dr = s.drag.as_ref().unwrap();
            (dr.paths.clone(), dr.target.clone())
        };
        let mode = drop_mode(s, &paths, target.as_ref(), shift);
        if let Some(dr) = &mut s.drag {
            if dr.shift != shift || dr.mode != mode {
                dr.shift = shift;
                dr.mode = mode;
                changed = true;
            }
        }
        tx.wake_after(std::time::Duration::from_millis(16));
    }
    sync_watch(s);
    changed |= drain_watch(s);
    changed |= drain_osdrop(s, tx);
    if std::env::var_os("LYRE_TRACE").is_some() && s.trace_tick % 60 == 0 {
        #[cfg(target_os = "windows")]
        if let Some(hwnd) = frame::hwnd() {
            osdrag::win::trace_registration(hwnd);
        }
    }
    s.trace_tick = s.trace_tick.wrapping_add(1);
    // Clicking away from the address editor cancels it, as Explorer does.
    if s.address_edit.as_ref().is_some_and(|e| !e.focused) {
        s.address_edit = None;
        changed = true;
    }
    changed |= drain_search(s);
    if s.search_busy {
        tx.wake_after(std::time::Duration::from_millis(40));
    }
    changed |= drain_update(s);
    if s.update_busy {
        tx.wake_after(std::time::Duration::from_millis(60));
    }
    changed |= drain_scan(s);
    changed |= cloudui::drain(s, tx);
    let mut bin_answer = None;
    if let Some(rx) = &s.bin_rx {
        while let Ok(items) = rx.try_recv() {
            bin_answer = Some(items);
        }
        if let Some(items) = bin_answer.take() {
            s.bin_cache = Some((Instant::now(), items.clone()));
            apply_bin_items(s, items);
            s.bin_rx = None;
            // A delete's outcome is put up while the bin reloads behind it; the
            // reload answering must not wipe out what the delete said.
            if s.notice == BIN_READING {
                s.notice = "Recycle Bin".into();
            }
            changed = true;
        } else {
            tx.wake_after(std::time::Duration::from_millis(30));
        }
    }
    if s.scan_rx.is_some() {
        // Keep frames coming so the count climbing is visible and the answer is
        // picked up promptly.
        tx.wake_after(std::time::Duration::from_millis(30));
    }
    // Following the desktop means noticing when it changes while running. Asking
    // costs a registry read on Windows and a child process elsewhere, so only
    // Windows re-asks; the others settle it at launch and when it is chosen.
    #[cfg(target_os = "windows")]
    if s.theme == theme::Theme::System
        && s.theme_at.elapsed() >= std::time::Duration::from_secs(2)
    {
        s.theme_at = Instant::now();
        let dark = s.theme.is_dark();
        if dark != s.dark {
            s.dark = dark;
            changed = true;
        }
    }
    if !headless {
        sync_backdrop(s);
    }
    changed |= drain_openwith(s);
    if s.openwith_rx.is_some() {
        tx.wake_after(std::time::Duration::from_millis(16));
    }
    // The submenu belongs to the menu it opened from, and closes a moment
    // after the pointer settles on another row.
    if s.openwith_sub.is_some() && s.menu.is_none() {
        s.openwith_sub = None;
        s.openwith_close_at = None;
        changed = true;
    }
    if let Some(at) = s.openwith_close_at {
        let now = Instant::now();
        if now >= at {
            s.openwith_sub = None;
            s.openwith_close_at = None;
            changed = true;
        } else {
            tx.wake_after(at - now);
        }
    }
    // The keyboard-navigation flash fades after a moment; keep frames coming
    // until it clears so the redraw lands.
    if let Some(at) = s.reveal_at {
        if at.elapsed() >= std::time::Duration::from_millis(600) {
            s.reveal = None;
            s.reveal_at = None;
            changed = true;
        } else {
            tx.wake_after(std::time::Duration::from_millis(50));
        }
    }
    // A rubber band held near the viewport's edge keeps scrolling the list and
    // extends itself, so one drag can cross a long folder. The band's local y
    // moves with the scroll: the pointer's window point stays put.
    let auto_scroll = s.marquee.as_ref().map_or(0, |m| m.auto_scroll);
    if auto_scroll != 0 {
        let max = s.scroll_max.get();
        let off = s.scroll_off.get();
        let next = (off + auto_scroll as f32 * 28.0).clamp(0.0, max);
        if next != off {
            tx.scroll_to_instant("viewport", 0.0, next);
            // The band is held in viewport-local window points: the pointer does
            // not move while the list scrolls under it, so its ends stay put and
            // the moving rows are what enter the band.
            apply_marquee(s);
            changed = true;
        }
        tx.wake_after(std::time::Duration::from_millis(16));
    }
    // This PC notices a stick plugged in while the window is open.
    if s.view == View::ThisPc && s.volumes_at.elapsed() >= std::time::Duration::from_secs(3) {
        refresh_volumes(s);
    }
    changed |= drain_volumes(s);
    let was_held = shell_held(s);
    changed |= drain_shell_menu(s);
    sync_shell_menu(s);
    // A menu held back for Windows' items shows when they come or the wait
    // runs out, whichever is first.
    if let Some(until) = s.shell_hold {
        let now = Instant::now();
        if s.shell_pending.is_some() && now < until {
            tx.wake_after(until - now);
        } else {
            s.shell_hold = None;
            changed = true;
        }
    }
    // The commit that shows a held menu comes from here, not from the click,
    // and Rune mounts what no input caused at once. Ask for the entrance.
    if menu_released(s, was_held) {
        tx.animated();
    }
    if s.search_edit.text != s.search_query {
        let q = s.search_edit.text.clone();
        if q.trim().is_empty() {
            clear_search(s);
            refresh_visible(s);
        } else if s.search_pending.as_ref().map(|(text, _)| text) != Some(&q) {
            // Wait for the typing to stop. Every keystroke used to start a fresh
            // walk and throw the previous one away, so a six-letter query meant
            // six walks of the disk to answer one of them.
            s.search_pending = Some((q, Instant::now() + std::time::Duration::from_millis(180)));
        }
        changed = true;
    }
    if let Some((text, due)) = s.search_pending.clone()
        && Instant::now() >= due
    {
        s.search_pending = None;
        if text == s.search_edit.text {
            start_search(s, text);
        }
        changed = true;
    }
    if s.search_pending.is_some() {
        tx.wake_after(std::time::Duration::from_millis(60));
    }
    changed
}

/// Stop the scan in flight, if there is one, and forget its answer.
fn cancel_scan(s: &mut App) {
    use std::sync::atomic::Ordering;

    if let Some(cancel) = s.scan_cancel.take() {
        cancel.store(true, Ordering::Relaxed);
    }
    s.scan_rx = None;
    s.scan_want = None;
    s.scan_seen = 0;
}

/// Read the folder at `s.root` on a worker thread, so a slow one never freezes
/// the window. Progress and the finished list arrive through `drain_scan`.
fn begin_scan(s: &mut App) {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    cancel_scan(s);
    let path = s.root.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    s.scan_rx = Some(rx);
    s.scan_want = Some(path.clone());
    s.scan_cancel = Some(cancel.clone());
    let waker = s.waker.clone();
    let flag = cancel.clone();
    std::thread::spawn(move || {
        let (entries, scan_ms) = scan_until(&path, &flag, |seen| {
            let _ = tx.send(ScanMsg::Progress(seen));
        });
        let cancelled = flag.load(Ordering::Relaxed);
        let answer = ScanDone {
            path,
            entries,
            scan_ms,
            cancelled,
        };
        if tx.send(ScanMsg::Done(Box::new(answer))).is_ok()
            && let Some(wake) = waker
        {
            wake();
        }
    });
}

/// Drain the scan worker's messages; true to redraw.
fn drain_scan(s: &mut App) -> bool {
    let Some(rx) = s.scan_rx.take() else {
        return false;
    };
    let mut done = None;
    let mut changed = false;
    while let Ok(msg) = rx.try_recv() {
        match msg {
            ScanMsg::Progress(seen) => {
                s.scan_seen = seen;
                changed = true;
            }
            ScanMsg::Done(result) => done = Some(result),
        }
    }
    let Some(result) = done else {
        // Still reading; keep the receiver for the next frame.
        s.scan_rx = Some(rx);
        return changed;
    };
    // A folder listing has no place on a page drawn from state. A scan still
    // running when the person opened This PC, the Gallery or the bin used to
    // land here and replace that page with the last real folder. Keep the
    // channel bookkeeping intact for the scan actually wanted.
    if s.view != View::Files || s.scan_want.as_deref() != Some(result.path.as_path()) {
        s.scan_rx = Some(rx);
        return changed;
    }
    s.scan_want = None;
    s.scan_cancel = None;
    s.scan_seen = 0;
    if result.cancelled {
        return changed;
    }
    s.entries = result.entries;
    s.scan_ms = result.scan_ms;
    refresh_visible(s);
    if let Some(target) = s.pending_reveal_path.take()
        && let Some(ei) = s.entries.iter().position(|e| e.path == target)
    {
        select_entry(s, ei);
        s.reveal = Some(ei);
        s.reveal_at = Some(std::time::Instant::now());
    }
    true
}

/// Where a window can be, as one step of its history: a folder, or one of the
/// pages that is drawn from state rather than read from disk.
///
/// This PC, Quick Access and the Gallery have no path of their own. They keep
/// the last real folder behind them only so a return to it still reloads, and
/// that folder was all history used to record: it is why Back out of a folder
/// skipped the page and landed on whatever the page had been opened from.
#[derive(Clone)]
struct Spot {
    view: View,
    root: PathBuf,
}

/// Where the window is now, as history records it.
fn spot_of(s: &App) -> Spot {
    Spot { view: s.view, root: s.root.clone() }
}

/// Put the window back on a recorded step.
///
/// Each arm is what the rail's press for that page does, so going back to a
/// page and pressing its row cannot draw it two different ways.
fn restore(s: &mut App, spot: Spot) {
    match spot.view {
        // A folder can be gone by the time the step is walked back over: a
        // deleted directory, an unplugged drive. Explorer says the location is
        // not available and stays where it is, rather than drawing an empty
        // folder that is not empty.
        View::Files => {
            let path = link_target_to_read(&spot.root).unwrap_or(spot.root);
            if path.is_dir() {
                set_location(s, path);
            } else {
                s.notice = format!("{} is not available here", path.display());
            }
        }
        View::QuickAccess => load(s, Fixture::QuickAccess),
        View::RecycleBin => open_recycle_bin(s),
        View::ThisPc => {
            load(s, Fixture::ThisPc);
            refresh_volumes(s);
        }
        // Pictures can be removed between the step being taken and walked back
        // to; there is then no Gallery to draw and the window stays put.
        View::Gallery => match gallery_folder() {
            Some(pictures) => show_gallery(s, pictures),
            None => s.notice = "Pictures is not available here".into(),
        },
        View::Cloud => cloudui::show_cloud(s),
        View::Remote => match cloud::Loc::parse(&spot.root.to_string_lossy()) {
            Some(loc) => cloudui::show_remote(s, loc),
            None => cloudui::show_cloud(s),
        },
    }
}

/// Navigate to a folder and start reading it.
fn set_location(s: &mut App, path: PathBuf) {
    clear_search(s);
    s.address_edit = None;
    s.drag = None;
    s.drag_press = None;
    s.os_hover = None;
    s.marquee = None;
    s.marquee_rects.borrow_mut().clear();
    let crumbs: Vec<String> = path
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .filter(|part| part != "\\" && part != "/")
        .collect();
    // The home folder is named "Home" rather than after the account, so the word
    // means the same thing in a tab as it does in the rail.
    let tab = if place_of(View::Files, &path) == Place::Home {
        "Home".to_string()
    } else {
        crumbs.last().cloned().unwrap_or_else(|| "Lyre".into())
    };
    s.root = path;
    // The list fills in when the worker answers; until then the status bar says
    // the folder is being read.
    s.entries.clear();
    s.scan_ms = 0.0;
    s.crumbs = crumbs;
    s.tab = tab.clone();
    s.search = format!("Search {tab}");
    s.search_edit.text.clear();
    s.quick_filter.clear();
    s.view = View::Files;
    s.contextual = false;
    s.groups.clear();
    clear_selection(s);
    s.notice.clear();
    s.menu = None;
    s.keep_order = false;
    s.count_override = None;
    refresh_visible(s);
    begin_scan(s);
}

fn go(s: &mut App, path: PathBuf) {
    s.menu = None;
    // A drive, or a folder inside one, is read by its worker rather than from disk.
    if let Some(loc) = cloud::Loc::parse(&path.to_string_lossy()) {
        return cloudui::go_remote(s, loc);
    }
    // Quick Access and This PC keep the last real root behind them, so a return
    // to that same folder must still reload; only a no-op while already showing
    // it as a file list.
    if path == s.root && s.view == View::Files {
        return;
    }
    // A folder listed through a link can lead nowhere, and a folder can be
    // deleted between the listing and the press. Explorer says the location is
    // not available and stays where it is; so does this, rather than showing an
    // empty folder that is not empty.
    if !path.is_dir() {
        s.notice = format!("{} is not available here", path.display());
        return;
    }
    // The folder as it is meant: a link the shell will not read through opens
    // the folder it names instead of an empty page.
    let path = link_target_to_read(&path).unwrap_or(path);
    s.history.push(spot_of(s));
    s.forward.clear();
    set_location(s, path);
}

/// Open Quick Access. A re-press is a no-op, as with the other pages.
fn open_quick_access(s: &mut App) {
    s.menu = None;
    if s.view == View::QuickAccess {
        return;
    }
    s.history.push(spot_of(s));
    s.forward.clear();
    load(s, Fixture::QuickAccess);
}

/// Open This PC. A re-press only re-reads the drives, which is what its row is
/// for, rather than adding a step that Back would have to walk out of.
fn open_this_pc(s: &mut App) {
    s.menu = None;
    if s.view == View::ThisPc {
        refresh_volumes(s);
        return;
    }
    s.history.push(spot_of(s));
    s.forward.clear();
    load(s, Fixture::ThisPc);
    refresh_volumes(s);
}

/// Open the Recycle Bin as a folder of its own records. macOS uses the same
/// freedesktop-style store Lyre deletes into, which is not Finder's bin; say so
/// rather than showing an empty folder that looks like the whole trash.
fn open_recycle_bin(s: &mut App) {
    s.menu = None;
    s.bin_confirm = false;
    // Lyre's Unix trash is freedesktop's, not Finder's ~/.Trash, so an in-app
    // listing here would show only Lyre's own deletions. Open the real one.
    #[cfg(target_os = "macos")]
    {
        if let Some(trash) = home_dir().map(|h| h.join(".Trash")) {
            let _ = std::process::Command::new("open").arg(&trash).spawn();
            s.notice = "Opened Finder's Trash. Lyre's in-app bin lists its own deletions only.".into();
        } else {
            s.notice = "Finder's Trash is not available here.".into();
        }
        return;
    }
    if s.view != View::RecycleBin {
        s.history.push(spot_of(s));
        s.forward.clear();
    }
    s.view = View::RecycleBin;
    s.root = PathBuf::new();
    s.tab = "Recycle Bin".into();
    s.crumbs = vec!["Recycle Bin".into()];
    s.search = "Search Recycle Bin".into();
    s.search_edit.text.clear();
    s.searching = false;
    s.search_hits.clear();
    clear_search(s);
    clear_selection(s);
    spawn_bin_scan(s);
}

const BIN_READING: &str = "Reading the Recycle Bin…";

/// Read the bin's records off the UI thread. A full bin holds thousands of
/// items; doing this on the window thread froze it for seconds.
fn spawn_bin_scan(s: &mut App) {
    s.bin_rx = None;
    if let Some((at, items)) = &s.bin_cache
        && at.elapsed() < std::time::Duration::from_secs(15)
    {
        apply_bin_items(s, items.clone());
        return;
    }
    s.entries.clear();
    s.bin_items.clear();
    s.visible.clear();
    clear_selection(s);
    s.marquee_rects.borrow_mut().clear();
    s.count = 0;
    s.notice = BIN_READING.into();
    let (tx, rx) = std::sync::mpsc::channel();
    s.bin_rx = Some(rx);
    let waker = s.waker.clone();
    std::thread::spawn(move || {
        let items = fileops::bin_list();
        let _ = tx.send(items);
        if let Some(wake) = waker {
            wake();
        }
    });
}

/// Rebuild the bin listing from a scan answered on the worker thread.
fn apply_bin_items(s: &mut App, items: Vec<fileops::BinItem>) {
    let path_of = |i: usize| s.entries.get(i).map(|e| e.path.clone());
    let sel_paths: Vec<String> = s.selected.iter().filter_map(|&i| path_of(i)).collect();
    let foc_path = s.focused.and_then(path_of);
    let anc_path = s.anchor.and_then(path_of);
    let mut entries = Vec::with_capacity(items.len());
    for item in &items {
        let name = Path::new(&item.original)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| item.original.to_string_lossy().into_owned());
        let is_dir = item.is_dir;
        let kind = classify(&name, is_dir);
        let type_label = type_label_for(&name, is_dir, kind);
        let modified_at = metadata::system_time_to_secs(item.when);
        let modified = modified_at.map(format_time).unwrap_or_default();
        entries.push(Entry {
            name,
            path: item.content.to_string_lossy().into_owned(),
            is_dir,
            size: item.size,
            modified,
            modified_at,
            type_label,
            kind,
            hidden: false,
            system: false,
            fixture: false,
            fixture_size: String::new(),
        });
    }
    s.count = entries.len();
    s.entries = entries;
    s.bin_items = items;
    s.visible = (0..s.entries.len()).collect();
    s.groups.clear();
    s.marquee_rects.borrow_mut().clear();
    remap_selection_by_path(s, &sel_paths, foc_path.as_deref(), anc_path.as_deref());
}

/// Step back, reporting whether the window has something new to draw: `poll`
/// asks for a frame only when it is told so, and a step back to a page starts no
/// scan whose answer would mark the frame instead.
fn go_back(s: &mut App) -> bool {
    match s.history.pop() {
        Some(previous) => {
            s.forward.push(spot_of(s));
            restore(s, previous);
        }
        None => s.notice = "Nothing to go back to".into(),
    }
    true
}

/// Step forward, with the same report as `go_back`.
fn go_forward(s: &mut App) -> bool {
    match s.forward.pop() {
        Some(next) => {
            s.history.push(spot_of(s));
            restore(s, next);
        }
        None => s.notice = "Nothing to go forward to".into(),
    }
    true
}

/// Whether Up has somewhere to go.
///
/// A folder does, and so does the Gallery, whose root is the Pictures library
/// it is drawn from. Quick Access and This PC do not: they are places that keep
/// the last real root behind them only so a return to it still reloads, so
/// reading the parent off that root walked out of a page that is not in a folder
/// at all. This PC offered Up to `C:\Users\<name>` because it was sitting on
/// the home folder it had replaced.
fn can_go_up(s: &App) -> bool {
    if s.view == View::Remote {
        return true;
    }
    matches!(s.view, View::Files | View::Gallery) && s.root.parent().is_some()
}

fn go_up(s: &mut App) {
    if s.view == View::Remote {
        return cloudui::go_up(s);
    }
    let parent = can_go_up(s).then(|| s.root.parent()).flatten().map(Path::to_path_buf);
    match parent {
        Some(parent) => go(s, parent),
        None => s.notice = "Already at the root".into(),
    }
}

fn navigate(s: &mut App, index: usize) {
    s.menu = None;
    match index {
        0 => open_home(s),
        2 => open_quick_access(s),
        9 => open_this_pc(s),
        10 => cloudui::open_cloud(s),
        11 => open_recycle_bin(s),
        1 => go_gallery(s),
        i => {
            match place_path(i) {
                Some(path) if path.is_dir() => go(s, path),
                Some(path) => s.notice = format!("{} is not available here", path.display()),
                None => s.notice = "This place is not available here".into(),
            }
        }
    }
}

/// Open the home folder. Unlike Quick Access, This PC and Gallery, this is a
/// folder that exists, so it navigates like any other: its breadcrumbs are the
/// real ones and Up goes to the folder that holds it.
fn open_home(s: &mut App) {
    match home_dir() {
        Some(home) if home.is_dir() => go(s, home),
        Some(home) => s.notice = format!("{} is not available here", home.display()),
        None => s.notice = "Home is not available here".into(),
    }
}

/// Read the attached volumes again, on a worker thread.
///
/// A drive's label and free space are asked of the drive itself, and a network
/// drive whose connection went away, most often across sleep, can take tens of
/// seconds to answer. Read here, that froze the window every time This PC
/// re-read its drives. Only one read runs at a time, so a drive that never
/// answers cannot pile threads up; the answer lands through `drain_volumes`.
fn refresh_volumes(s: &mut App) {
    s.volumes_at = Instant::now();
    // Headless renders and tests have no event loop to wake, and read in place
    // so what they draw is settled.
    let Some(wake) = s.waker.clone().filter(|_| !is_headless()) else {
        let found = volumes::enumerate();
        apply_volumes(s, found);
        return;
    };
    if s.volumes_rx.is_some() {
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    s.volumes_rx = Some(rx);
    std::thread::spawn(move || {
        if tx.send(volumes::enumerate()).is_ok() {
            wake();
        }
    });
}

/// Take the volume read's answer, if it has come; true to redraw.
fn drain_volumes(s: &mut App) -> bool {
    use std::sync::mpsc::TryRecvError;

    let Some(rx) = &s.volumes_rx else {
        return false;
    };
    match rx.try_recv() {
        Ok(found) => {
            s.volumes_rx = None;
            apply_volumes(s, found);
            true
        }
        Err(TryRecvError::Empty) => false,
        Err(TryRecvError::Disconnected) => {
            s.volumes_rx = None;
            false
        }
    }
}

/// Show a fresh volume list, keeping the selected card when it is still there so
/// a refresh does not drop the selection.
fn apply_volumes(s: &mut App, found: Vec<volumes::Volume>) {
    let selected = s.volumes_selected.and_then(|i| s.volumes.get(i)).map(|v| v.path.clone());
    s.volumes = found;
    s.volumes_selected = selected.and_then(|path| s.volumes.iter().position(|v| v.path == path));
    if s.view == View::ThisPc {
        s.count = s.volumes.len();
        s.count_override = Some(s.volumes.len());
    }
}

fn load(s: &mut App, f: Fixture) {
    s.groups.clear();
    s.address_edit = None;
    s.drag = None;
    s.drag_press = None;
    s.os_hover = None;
    s.marquee = None;
    s.marquee_rects.borrow_mut().clear();
    s.contextual = false;
    clear_selection(s);
    s.notice.clear();
    s.search_edit.text.clear();
    s.quick_filter.clear();
    match f {
        Fixture::QuickAccess => {
            s.view = View::QuickAccess;
            s.tab = "Quick Access".into();
            s.crumbs = vec!["Quick Access".into()];
            s.search = "Search Quick Access".into();
            s.count = 0;
            s.selection_detail.clear();
            refresh_recent(s);
        }
        Fixture::Downloads => {
            s.view = View::Files;
            s.tab = "Downloads".into();
            s.crumbs = vec!["Downloads".into()];
            s.search = "Search Downloads".into();
            s.count = 16;
            s.selection_detail.clear();
            let today = "11/6/2026  9:47 AM";
            let yest = "11/5/2026  10:33 PM";
            s.entries = vec![
                make_entry(
                    "Brisk-v2.3.9-windows-x86_64",
                    today,
                    "Application",
                    "21,774 KB",
                    Kind::App,
                ),
                make_entry(
                    "Firefox Installer",
                    today,
                    "Application",
                    "497 KB",
                    Kind::App,
                ),
                make_entry(
                    "cairn-export-20261101.tar",
                    today,
                    "Compressed Archi...",
                    "1,813 KB",
                    Kind::Archive,
                ),
                make_entry(
                    "Brisk",
                    "11/6/2026 10:27 AM",
                    "File folder",
                    "",
                    Kind::Folder,
                ),
                make_entry(
                    "WorkBuddy-win32-x64-user-5.9.4.425936...",
                    yest,
                    "Application",
                    "495,154 KB",
                    Kind::App,
                ),
                make_entry(
                    "WarpSetup",
                    "11/5/2026 10:32 PM",
                    "Application",
                    "132,857 KB",
                    Kind::App,
                ),
                make_entry(
                    "VencordInstaller",
                    "11/5/2026 10:27 PM",
                    "Application",
                    "11,295 KB",
                    Kind::App,
                ),
                make_entry(
                    "windowsdesktop-runtime-6.0.36-win-x64",
                    "11/5/2026 10:24 PM",
                    "Application",
                    "56,036 KB",
                    Kind::App,
                ),
                make_entry(
                    "Bootstrap-v2.11.4",
                    "11/5/2026 10:24 PM",
                    "Application",
                    "12,295 KB",
                    Kind::App,
                ),
                make_entry(
                    "DiscordSetup",
                    "11/5/2026 10:18 PM",
                    "Application",
                    "156,756 KB",
                    Kind::App,
                ),
                make_entry(
                    "Heroic-2.2.4-Setup-x64",
                    "11/5/2026 10:09 PM",
                    "Application",
                    "151,202 KB",
                    Kind::App,
                ),
                make_entry(
                    "AnkerLauncher-win-Setup",
                    "11/5/2026 10:09 PM",
                    "Application",
                    "37,290 KB",
                    Kind::App,
                ),
                make_entry(
                    "HonorWorkStation 5.5.1.54(C233HONOR...",
                    "11/5/2026 10:08 PM",
                    "ZIP File",
                    "962,092 KB",
                    Kind::Archive,
                ),
                make_entry(
                    "fdm_x64_setup",
                    "11/5/2026 10:06 PM",
                    "Application",
                    "50,923 KB",
                    Kind::App,
                ),
                make_entry(
                    "Git-2.51.0-64-bit",
                    "11/5/2026  9:58 PM",
                    "Application",
                    "68,412 KB",
                    Kind::App,
                ),
                make_entry(
                    "node-v24.11.0-x64",
                    "11/5/2026  9:51 PM",
                    "Application",
                    "31,026 KB",
                    Kind::App,
                ),
            ];
            s.groups = vec![(0, "Today".into()), (4, "Yesterday".into())];
        }
        Fixture::Screenshots => {
            s.view = View::Files;
            s.mode = Mode::Grid;
            s.preview = true;
            s.contextual = true;
            s.tab = "Screenshots".into();
            s.crumbs = vec!["Pictures".into(), "Screenshots".into()];
            s.search = "Search Screenshots".into();
            s.count = 5;
            s.selected = vec![1];
            s.focused = Some(1);
            s.selection_detail = "1 item selected  131 KB".into();
            let d = "11/6/2026 10:39 AM";
            s.entries = vec![
                make_entry(
                    "Screenshot 2026-11-06 095523",
                    d,
                    "PNG File",
                    "131 KB",
                    Kind::Image,
                ),
                make_entry(
                    "Screenshot 2026-11-06 103957",
                    d,
                    "PNG File",
                    "131 KB",
                    Kind::Image,
                ),
                make_entry(
                    "Screenshot 2026-11-06 104522",
                    d,
                    "PNG File",
                    "131 KB",
                    Kind::Image,
                ),
                make_entry(
                    "Screenshot 2026-11-06 111606",
                    d,
                    "PNG File",
                    "131 KB",
                    Kind::Image,
                ),
                make_entry(
                    "Screenshot 2026-11-06 111619",
                    d,
                    "PNG File",
                    "131 KB",
                    Kind::Image,
                ),
            ];
        }
        Fixture::ThisPc => {
            s.view = View::ThisPc;
            s.tab = "This PC".into();
            s.crumbs = vec!["This PC".into()];
            s.search = "Search This PC".into();
            s.count = 1;
            s.selection_detail.clear();
            s.entries.clear();
        }
    }
    let authored_count = s.count;
    s.keep_order = true;
    s.count_override = Some(authored_count);
    refresh_visible(s);
}

fn init() -> App {
    init_with(None)
}

/// A window's state: the launch's own folder, or with `moved`, a tab dragged
/// out of another window, which arrives with its listing and history.
fn init_with(moved: Option<Tab>) -> App {
    let started = std::time::Instant::now();
    // Where to start. An explicit path is a request: the folder handler passing a
    // folder to open, or LYRE_RUNE_PATH for development. With neither, the window
    // opens on Quick Access rather than on whatever folder the process happened
    // to start in, which for an installed copy is its own install folder.
    let launched = if moved.is_some() { None } else { defaultmanager::startup_path().map(PathBuf::from) };
    let requested = match &moved {
        Some(tab) => Some(tab.root.clone()),
        None => picker::request()
            .map(|request| picker::start_folder(request, home_dir().as_deref()))
            .or_else(|| std::env::var("LYRE_RUNE_PATH").map(PathBuf::from).ok())
            .or_else(|| launched.clone()),
    };
    let start_quick_access = requested.is_none();
    let root = match requested {
        // A link the shell will not read through is shown as the folder it
        // names, the same as pressing one opens it.
        Some(path) => link_target_to_read(&path).unwrap_or(path),
        None => home_dir().unwrap_or_else(|| {
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
        }),
    };
    let launch_folder = launched.filter(|launched| instance::same_folder(launched, &root)).map(|_| root.clone());
    let scan_at = std::time::Instant::now();
    // A moved tab brings its own listing; the root is read again after it lands.
    let (entries, scan_ms) = if moved.is_some() { (Vec::new(), 0.0) } else { scan(&root) };
    timing("init scan", scan_at);
    let crumbs: Vec<String> = root
        .components()
        .map(|p| p.as_os_str().to_string_lossy().into_owned())
        .filter(|s| s != "\\" && s != "/")
        .collect();
    let tab = crumbs.last().cloned().unwrap_or_else(|| "Lyre".into());
    let count = entries.len();
    // One worker extracts shell icons in request order, so the rows on screen
    // get theirs first and a folder of installers never stalls a frame.
    let (icon_tx, icon_jobs) = std::sync::mpsc::channel::<IconJob>();
    let (icon_done, icon_rx) = std::sync::mpsc::channel::<IconDone>();
    let (rescan_tx, rescan_rx) = std::sync::mpsc::channel::<watch::Refreshed>();
    let (osdrop_tx, osdrop_rx) = std::sync::mpsc::channel::<osdrag::OsDragMsg>();
    let (shell_tx, shell_rx) = std::sync::mpsc::channel::<ShellMsg>();
    osdrag::sweep_stale();
    fileops::sweep_stale_backups();
    std::thread::spawn(move || {
        imagery::prepare_thread();
        while let Ok(job) = icon_jobs.recv() {
            let picture = if job.by_type {
                imagery::type_icon_rgba(&job.path, job.px)
            } else {
                imagery::icon_rgba(&job.path, job.is_dir, job.px)
            };
            if icon_done.send(IconDone { key: job.key, picture }).is_err() {
                break;
            }
        }
        imagery::release_thread();
    });
    let mut app = App {
        dark: true,
        theme: theme::Theme::System,
        theme_at: Instant::now(),
        custom: theme::CustomTheme::default(),
        custom_open: false,
        custom_hex: TextEdit::default(),
        custom_hex_invalid: false,
        startup_transparent: cfg!(target_os = "macos"),
        applied_backdrop: None,
        view: View::Files,
        mode: Mode::Details,
        preview: false,
        contextual: false,
        root,
        crumbs,
        search: format!("Search {tab}"),
        tab,
        entries,
        bin_items: Vec::new(),
        groups: Vec::new(),
        visible: Vec::new(),
        selected: Vec::new(),
        focused: None,
        anchor: None,
        reveal: None,
        reveal_at: None,
        marquee: None,
        drag: None,
        drag_press: None,
        col_w: [NAME_W, DATE_W, TYPE_W, SIZE_W],
        rail_w: RAIL_W,
        count,
        selection_detail: String::new(),
        notice: String::new(),
        search_edit: TextEdit::default(),
        history: Vec::new(),
        forward: Vec::new(),
        sort: 0,
        sort_desc: false,
        group_by_date: false,
        filter: Filter::All,
        compact: false,
        show_hidden: false,
        show_protected: false,
        show_extensions: true,
        nav_open: true,
        menu: None,
        favorites: Vec::new(),
        recent: Vec::new(),
        pinned: Vec::new(),
        menu_hidden: Vec::new(),
        menu_shown: Vec::new(),
        hidden_places: Vec::new(),
        customize_open: false,
        customize_expanded: Vec::new(),
        customize_item: None,
        customize_tab: MenuScope::Items,
        shell_menu: false,
        shell_built: None,
        shell_built_wanted: None,
        shell_built_at: None,
        shell_pending: None,
        shell_run_after: None,
        shell_hold: None,
        shell_warmed: false,
        shell_error: None,
        shell_tx,
        shell_rx,
        prefs_sig: String::new(),
        prefs_saved: RefCell::new((String::new(), std::collections::BTreeMap::new())),
        icon_cache: RefCell::new(HashMap::new()),
        icon_tx,
        icon_rx,
        icons_pending: std::cell::Cell::new(0),
        waker: None,
        watch: None,
        watch_path: None,
        watch_rx: None,
        rescan_tx,
        rescan_rx,
        pending_refresh: None,
        address_edit: None,
        rect_crumb_tail: Live::new([0.0; 4]),
        tail_folders: Vec::new(),
        osdrop_tx,
        osdrop_rx: Some(osdrop_rx),
        drop_staged: Vec::new(),
        os_hover: None,
        os_drag: None,
        #[cfg(target_os = "windows")]
        pending_os_drag: None,
        type_ahead: String::new(),
        type_ahead_at: Instant::now(),
        quick_filter: String::new(),
        quick_filter_all: false,
        quick_filter_backspace_at: None,
        search_pending: None,
        search_cache: None,
        window_settled: (0, 0),
        window_pending: None,
        window_changed_at: Instant::now(),
        scale: std::cell::Cell::new(1.0),
        trace_tick: 0,
        thumb_cache: RefCell::new(HashMap::new()),
        clipboard: None,
        os_clipboard: None,
        transfer: None,
        op_rx: None,
        op_cancel: None,
        op_cut_paths: None,
        preview_facts: RefCell::new(None),
        rail_open: Vec::new(),
        scan_rx: None,
        scan_want: None,
        scan_cancel: None,
        bin_rx: None,
        bin_cache: None,
        bin_confirm: false,
        scan_seen: 0,
        dialog: None,
        dialog_focus: 0,
        undo: Vec::new(),
        redo: Vec::new(),
        openwith_rx: None,
        openwith_list: None,
        openwith_sub: None,
        openwith_close_at: None,
        openwith_anchor: std::cell::Cell::new(None),
        searching: false,
        search_hits: Vec::new(),
        search_matched: 0,
        search_scanned: 0,
        search_elapsed: 0,
        search_truncated: false,
        search_busy: false,
        search_query: String::new(),
        search_rx: None,
        search_cancel: None,
        update_rx: None,
        update_offer: None,
        update_busy: false,
        update_progress: None,
        update_installing: false,
        update_check_startup: true,
        startup_check_done: false,
        update_silent: false,
        prompt_default_manager: true,
        rect_new: Live::new([0.0; 4]),
        rect_sort: Live::new([0.0; 4]),
        rect_view: Live::new([0.0; 4]),
        rect_filter: Live::new([0.0; 4]),
        rect_more: Live::new([0.0; 4]),
        rect_window: Live::new([0.0; 4]),
        rect_pick_type: Live::new([0.0; 4]),
        laid_out_window: std::cell::Cell::new([0.0; 4]),
        pending_reveal_path: None,
        keep_order: false,
        count_override: None,
        zoom: false,
        scan_ms,
        quick_access_tab: 0,
        scroll_track: Live::new([0.0; 4]),
        scroll_thumb: Live::new([0.0; 4]),
        scroll_vis: Live::new(0.0),
        scroll_max: Live::new(0.0),
        scroll_off: Live::new(0.0),
        viewport_rect: Live::new([0.0; 4]),
        marquee_rects: RefCell::new(Vec::new()),
        volumes: Vec::new(),
        volumes_selected: None,
        volumes_at: Instant::now(),
        volumes_rx: None,
        tabs: Vec::new(),
        active_tab: 0,
        tab_drag: None,
        incoming_slot: None,
        window_key: multiwin::FIRST.to_string(),
        launch_folder,
        pick: picker::request().map(Pick::new),
        cloud: cloudui::CloudState::new(),
    };
    load_prefs(&mut app);
    if start_quick_access {
        // Before the first tab is captured, so the tab strip agrees with the view.
        load(&mut app, Fixture::QuickAccess);
    }
    refresh_visible(&mut app);
    app.tabs = vec![capture_tab(&app)];
    app.active_tab = 0;
    if let Some(tab) = moved {
        restore_tab(&mut app, &tab);
        app.tabs = vec![tab];
        // The update check and the default-app offer belong to the launch, which
        // the first window already made.
        app.startup_check_done = true;
        rescan_restored(&mut app);
    }
    app.prefs_sig = prefs_signature(&app);
    timing("init total", started);
    app
}

// ---------------------------------------------------------------- icons ----

fn circle(cx: f32, cy: f32, r: f32) -> Vec<[f32; 2]> {
    (0..16)
        .map(|i| {
            let a = i as f32 / 16.0 * std::f32::consts::TAU;
            [cx + r * a.cos(), cy + r * a.sin()]
        })
        .collect()
}

/// A filled five-point star: the mark Explorer gives Quick Access.
fn star(cx: f32, cy: f32, outer: f32, inner: f32) -> Vec<[f32; 2]> {
    (0..10)
        .map(|i| {
            let r = if i % 2 == 0 { outer } else { inner };
            let a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
            [cx + r * a.cos(), cy + r * a.sin()]
        })
        .collect()
}

fn stroke(points: Vec<[f32; 2]>, ink: Color) -> Shape {
    Shape::new().stroke(points, 1.3, ink)
}

fn closed(points: Vec<[f32; 2]>, ink: Color) -> Shape {
    Shape::new().stroke_with(points, true, 1.3, LineCap::Round, ink)
}

#[derive(Clone, Copy)]
enum Ico {
    New,
    Cut,
    Copy,
    Paste,
    Rename,
    Share,
    Delete,
    Sort,
    View,
    Filter,
    More,
    Details,
    Back,
    Forward,
    Up,
    Refresh,
    Search,
    ChevronRight,
    ChevronDown,
    Pin,
    Desktop,
    Downloads,
    Documents,
    Pictures,
    Music,
    Videos,
    ThisPc,
    Monitor,
    Minimize,
    Maximize,
    Restore,
    Close,
    Info,
    ShareSmall,
    SetBackground,
    RotateLeft,
    RotateRight,
    Star,
    Clock,
    Grid,
    List,
    Tiles,
    Check,
    Open,
    Eject,
    /// An application window: "Open with", and an app with no icon of its own.
    App,
    /// A padlock: an encrypted Seafile library.
    Lock,
    /// Two people: a group's Seafile library.
    People,
}

fn ico(p: Paint, which: Ico, size: f32, ink: Color) -> El {
    const W: f32 = 1.3;
    let sh = match which {
        Ico::New => closed(circle(12.0, 12.0, 8.0), ink)
            .line([12.0, 8.0], [12.0, 16.0], W, LineCap::Round, ink)
            .line([8.0, 12.0], [16.0, 12.0], W, LineCap::Round, ink),
        Ico::Cut => Shape::new()
            .stroke_with(circle(7.0, 17.0, 2.4), true, W, LineCap::Round, ink)
            .stroke_with(circle(17.0, 17.0, 2.4), true, W, LineCap::Round, ink)
            .stroke(vec![[9.0, 6.0], [16.0, 18.0]], W, ink)
            .stroke(vec![[15.0, 6.0], [8.0, 18.0]], W, ink),
        Ico::Copy => closed(
            vec![[4.0, 8.0], [14.0, 8.0], [14.0, 20.0], [4.0, 20.0]],
            ink,
        )
        .stroke(vec![[8.0, 4.0], [20.0, 4.0], [20.0, 16.0]], W, ink),
        Ico::Paste => closed(
            vec![[5.0, 6.0], [19.0, 6.0], [19.0, 20.0], [5.0, 20.0]],
            ink,
        )
        .stroke(vec![[9.0, 3.0], [15.0, 3.0]], W, ink)
        .line([9.0, 11.0], [15.0, 11.0], W, LineCap::Round, ink),
        Ico::Rename => closed(
            vec![[4.0, 5.0], [20.0, 5.0], [20.0, 19.0], [4.0, 19.0]],
            ink,
        )
        .line([8.0, 12.0], [16.0, 12.0], W, LineCap::Round, ink),
        Ico::Share => closed(
            vec![[4.0, 10.0], [4.0, 20.0], [20.0, 20.0], [20.0, 10.0]],
            ink,
        )
        .line([12.0, 4.0], [12.0, 14.0], W, LineCap::Round, ink)
        .stroke(vec![[9.0, 7.0], [12.0, 4.0], [15.0, 7.0]], W, ink),
        Ico::Delete => stroke(vec![[4.0, 6.0], [20.0, 6.0]], ink)
            .stroke(
                vec![[6.0, 6.0], [7.0, 20.0], [17.0, 20.0], [18.0, 6.0]],
                W,
                ink,
            )
            .line([10.0, 10.0], [10.0, 17.0], W, LineCap::Round, ink)
            .line([14.0, 10.0], [14.0, 17.0], W, LineCap::Round, ink),
        Ico::Sort => stroke(
            vec![[7.0, 19.0], [7.0, 5.0], [4.0, 8.0], [7.0, 5.0], [10.0, 8.0]],
            ink,
        )
        .stroke(
            vec![
                [17.0, 5.0],
                [17.0, 19.0],
                [14.0, 16.0],
                [17.0, 19.0],
                [20.0, 16.0],
            ],
            W,
            ink,
        ),
        Ico::View => Shape::new()
            .stroke_with(
                vec![[4.0, 5.0], [8.0, 5.0], [8.0, 9.0], [4.0, 9.0]],
                true,
                W,
                LineCap::Round,
                ink,
            )
            .stroke(vec![[11.0, 7.0], [20.0, 7.0]], W, ink)
            .stroke_with(
                vec![[4.0, 14.0], [8.0, 14.0], [8.0, 18.0], [4.0, 18.0]],
                true,
                W,
                LineCap::Round,
                ink,
            )
            .stroke(vec![[11.0, 16.0], [20.0, 16.0]], W, ink),
        Ico::Filter => Shape::new().fill(
            vec![
                [3.0, 5.0],
                [21.0, 5.0],
                [14.0, 13.0],
                [14.0, 20.0],
                [10.0, 18.0],
                [10.0, 13.0],
            ],
            ink,
        ),
        Ico::More => Shape::new()
            .fill(circle(5.0, 12.0, 1.6), ink)
            .fill(circle(12.0, 12.0, 1.6), ink)
            .fill(circle(19.0, 12.0, 1.6), ink),
        Ico::Details => closed(
            vec![[3.0, 5.0], [21.0, 5.0], [21.0, 19.0], [3.0, 19.0]],
            ink,
        )
        .line([14.0, 5.0], [14.0, 19.0], W, LineCap::Round, ink),
        Ico::Back => stroke(vec![[20.0, 12.0], [5.0, 12.0]], ink).stroke(
            vec![[11.0, 6.0], [5.0, 12.0], [11.0, 18.0]],
            W,
            ink,
        ),
        Ico::Forward => stroke(vec![[4.0, 12.0], [19.0, 12.0]], ink).stroke(
            vec![[13.0, 6.0], [19.0, 12.0], [13.0, 18.0]],
            W,
            ink,
        ),
        Ico::Up => stroke(vec![[12.0, 20.0], [12.0, 4.0]], ink).stroke(
            vec![[6.0, 10.0], [12.0, 4.0], [18.0, 10.0]],
            W,
            ink,
        ),
        // A clockwise arc open at the top right, ending in a corner arrowhead,
        // the shape Fluent and Explorer use for refresh.
        Ico::Refresh => Shape::new().stroke_svg(
            "M20 12A8 8 0 1 1 12 4C14.24 4 16.38 4.89 17.99 6.43L20 8.44M20 4V8.44H15.56",
            W,
            LineCap::Round,
            ink,
        ),
        Ico::Search => closed(circle(10.5, 10.5, 6.0), ink).line(
            [15.0, 15.0],
            [20.0, 20.0],
            W,
            LineCap::Round,
            ink,
        ),
        Ico::ChevronRight => stroke(vec![[9.0, 6.0], [15.0, 12.0], [9.0, 18.0]], ink),
        Ico::ChevronDown => stroke(vec![[6.0, 9.0], [12.0, 15.0], [18.0, 9.0]], ink),
        // Fluent UI System Icons `pin_24_filled` (MIT, Microsoft): the tilted
        // pushpin Explorer shows on pinned Quick access folders. Filled, because
        // the sidebar draws it at 9 to 10 px, where an outline breaks up.
        Ico::Pin => Shape::new().fill_svg(
            "M21.07 7.76L16.24 2.93C14.92 1.6 12.68 1.97 11.84 3.65L9.4 8.52C9.32 8.69 9.16 8.83 \
             8.98 8.89L4.81 10.33C3.94 10.63 3.68 11.74 4.33 12.4L7.44 15.5L3 19.94L3 21H4.06L8.5 \
             16.56L11.6 19.67C12.26 20.32 13.37 20.06 13.67 19.19L15.11 15.02C15.17 14.84 15.31 \
             14.69 15.48 14.6L20.35 12.16C22.03 11.32 22.4 9.08 21.07 7.76Z",
            ink,
        ),
        Ico::Desktop => closed(
            vec![[3.0, 5.0], [21.0, 5.0], [21.0, 16.0], [3.0, 16.0]],
            ink,
        )
        .line([12.0, 16.0], [12.0, 20.0], W, LineCap::Round, ink)
        .line([8.0, 20.0], [16.0, 20.0], W, LineCap::Round, ink),
        Ico::Downloads => stroke(vec![[12.0, 3.0], [12.0, 14.0]], ink)
            .stroke(vec![[8.0, 10.0], [12.0, 14.0], [16.0, 10.0]], W, ink)
            .stroke(
                vec![[4.0, 17.0], [4.0, 20.0], [20.0, 20.0], [20.0, 17.0]],
                W,
                ink,
            ),
        Ico::Documents => Shape::new().fill(
            vec![
                [5.0, 3.0],
                [14.0, 3.0],
                [19.0, 8.0],
                [19.0, 21.0],
                [5.0, 21.0],
            ],
            ink,
        ),
        Ico::Pictures => closed(
            vec![[3.0, 5.0], [21.0, 5.0], [21.0, 19.0], [3.0, 19.0]],
            ink,
        )
        .fill(circle(8.0, 10.0, 1.6), ink)
        .fill(vec![[4.0, 18.0], [10.0, 12.0], [16.0, 18.0]], ink),
        Ico::Music => Shape::new()
            .fill(
                vec![[10.0, 4.0], [19.0, 4.0], [19.0, 8.0], [10.0, 8.0]],
                ink,
            )
            .fill(circle(7.0, 18.0, 3.0), ink)
            .fill(circle(17.0, 16.0, 3.0), ink)
            .line([10.0, 6.0], [10.0, 18.0], W, LineCap::Round, ink)
            .line([19.0, 6.0], [19.0, 16.0], W, LineCap::Round, ink),
        Ico::Videos => Shape::new().fill(vec![[8.0, 5.0], [19.0, 12.0], [8.0, 19.0]], ink),
        Ico::ThisPc => closed(
            vec![[3.0, 5.0], [21.0, 5.0], [21.0, 16.0], [3.0, 16.0]],
            ink,
        )
        .line([12.0, 16.0], [12.0, 20.0], W, LineCap::Round, ink)
        .line([8.0, 20.0], [16.0, 20.0], W, LineCap::Round, ink),
        Ico::Monitor => Shape::new()
            .fill(
                vec![[2.0, 3.0], [22.0, 3.0], [22.0, 17.0], [2.0, 17.0]],
                ink,
            )
            .fill(
                vec![[9.0, 17.0], [15.0, 17.0], [15.0, 20.0], [9.0, 20.0]],
                ink,
            )
            .fill(
                vec![[6.0, 20.0], [18.0, 20.0], [18.0, 21.0], [6.0, 21.0]],
                ink,
            ),
        Ico::Minimize => stroke(vec![[6.0, 12.0], [18.0, 12.0]], ink),
        Ico::Maximize => closed(
            vec![[6.0, 6.0], [18.0, 6.0], [18.0, 18.0], [6.0, 18.0]],
            ink,
        ),
        Ico::Restore => closed(
            vec![[5.0, 9.0], [15.0, 9.0], [15.0, 19.0], [5.0, 19.0]],
            ink,
        )
        .stroke(
            vec![[9.0, 9.0], [9.0, 5.0], [19.0, 5.0], [19.0, 15.0], [15.0, 15.0]],
            W,
            ink,
        ),
        Ico::Close => stroke(vec![[6.0, 6.0], [18.0, 18.0]], ink).stroke(
            vec![[18.0, 6.0], [6.0, 18.0]],
            W,
            ink,
        ),
        Ico::Info => closed(circle(12.0, 12.0, 8.0), ink)
            .fill(circle(12.0, 8.0, 1.1), ink)
            .line([12.0, 11.0], [12.0, 16.0], W, LineCap::Round, ink),
        Ico::ShareSmall => closed(
            vec![[4.0, 10.0], [4.0, 20.0], [20.0, 20.0], [20.0, 10.0]],
            ink,
        )
        .line([12.0, 4.0], [12.0, 14.0], W, LineCap::Round, ink)
        .stroke(vec![[9.0, 7.0], [12.0, 4.0], [15.0, 7.0]], W, ink),
        Ico::SetBackground => closed(
            vec![[3.0, 5.0], [21.0, 5.0], [21.0, 17.0], [3.0, 17.0]],
            ink,
        )
        .line([8.0, 20.0], [16.0, 20.0], W, LineCap::Round, ink),
        Ico::RotateLeft => stroke(vec![[19.0, 9.0], [19.0, 5.0], [15.0, 5.0]], ink).stroke(
            vec![
                [5.0, 12.0],
                [5.0, 16.0],
                [8.0, 19.0],
                [12.0, 19.0],
                [17.0, 19.0],
                [19.0, 15.0],
                [19.0, 12.0],
            ],
            W,
            ink,
        ),
        Ico::RotateRight => stroke(vec![[5.0, 9.0], [5.0, 5.0], [9.0, 5.0]], ink).stroke(
            vec![
                [19.0, 12.0],
                [19.0, 16.0],
                [16.0, 19.0],
                [12.0, 19.0],
                [7.0, 19.0],
                [5.0, 15.0],
                [5.0, 12.0],
            ],
            W,
            ink,
        ),
        Ico::Star => closed(
            vec![
                [12.0, 3.5],
                [14.7, 9.0],
                [20.5, 9.6],
                [16.2, 13.6],
                [17.6, 19.5],
                [12.0, 16.4],
                [6.4, 19.5],
                [7.8, 13.6],
                [3.5, 9.6],
                [9.3, 9.0],
            ],
            ink,
        ),
        Ico::Clock => closed(circle(12.0, 12.0, 8.5), ink)
            .stroke(vec![[12.0, 7.0], [12.0, 12.0], [15.5, 14.0]], W, ink),
        Ico::Grid => Shape::new()
            .stroke_with(
                vec![[4.0, 4.0], [10.0, 4.0], [10.0, 10.0], [4.0, 10.0]],
                true,
                W,
                LineCap::Round,
                ink,
            )
            .stroke_with(
                vec![[14.0, 4.0], [20.0, 4.0], [20.0, 10.0], [14.0, 10.0]],
                true,
                W,
                LineCap::Round,
                ink,
            )
            .stroke_with(
                vec![[4.0, 14.0], [10.0, 14.0], [10.0, 20.0], [4.0, 20.0]],
                true,
                W,
                LineCap::Round,
                ink,
            )
            .stroke_with(
                vec![[14.0, 14.0], [20.0, 14.0], [20.0, 20.0], [14.0, 20.0]],
                true,
                W,
                LineCap::Round,
                ink,
            ),
        Ico::List => Shape::new()
            .fill(circle(5.0, 6.0, 1.2), ink)
            .fill(circle(5.0, 12.0, 1.2), ink)
            .fill(circle(5.0, 18.0, 1.2), ink)
            .line([9.0, 6.0], [20.0, 6.0], W, LineCap::Round, ink)
            .line([9.0, 12.0], [20.0, 12.0], W, LineCap::Round, ink)
            .line([9.0, 18.0], [20.0, 18.0], W, LineCap::Round, ink),
        Ico::Tiles => Shape::new()
            .fill(vec![[4.0, 5.0], [9.0, 5.0], [9.0, 10.0], [4.0, 10.0]], ink)
            .line([11.0, 6.0], [20.0, 6.0], W, LineCap::Round, ink)
            .line([11.0, 9.0], [17.0, 9.0], W, LineCap::Round, ink)
            .fill(vec![[4.0, 14.0], [9.0, 14.0], [9.0, 19.0], [4.0, 19.0]], ink)
            .line([11.0, 15.0], [20.0, 15.0], W, LineCap::Round, ink)
            .line([11.0, 18.0], [17.0, 18.0], W, LineCap::Round, ink),
        Ico::Check => stroke(vec![[5.0, 12.0], [10.0, 17.0], [19.0, 7.0]], ink),
        Ico::Lock => closed(vec![[6.0, 11.0], [18.0, 11.0], [18.0, 20.0], [6.0, 20.0]], ink)
            .stroke(vec![[8.5, 11.0], [8.5, 8.0], [9.5, 5.5], [12.0, 4.5], [14.5, 5.5], [15.5, 8.0], [15.5, 11.0]], W, ink),
        Ico::People => closed(circle(9.0, 8.5, 3.0), ink)
            .stroke_with(circle(16.5, 9.5, 2.3), true, W, LineCap::Round, ink)
            .stroke(vec![[3.5, 19.0], [4.5, 15.0], [9.0, 13.5], [13.5, 15.0], [14.5, 19.0]], W, ink)
            .stroke(vec![[15.0, 14.0], [18.5, 14.5], [20.5, 18.0]], W, ink),
        Ico::Open => stroke(
            vec![[4.0, 11.0], [4.0, 20.0], [20.0, 20.0], [20.0, 11.0]],
            ink,
        )
        .line([12.0, 15.0], [12.0, 4.0], W, LineCap::Round, ink)
        .stroke(vec![[8.0, 8.0], [12.0, 4.0], [16.0, 8.0]], W, ink),
        Ico::Eject => Shape::new()
            .fill(vec![[12.0, 4.5], [19.5, 15.0], [4.5, 15.0]], ink)
            .line([6.0, 19.0], [18.0, 19.0], W, LineCap::Round, ink),
        Ico::App => closed(
            vec![[3.5, 5.0], [20.5, 5.0], [20.5, 19.0], [3.5, 19.0]],
            ink,
        )
        .line([3.5, 9.0], [20.5, 9.0], W, LineCap::Round, ink)
        .fill(circle(6.0, 7.0, 0.8), ink)
        .fill(circle(8.6, 7.0, 0.8), ink),
    };
    let _ = p;
    canvas(sh.view_box(24.0, 24.0)).size(size, size)
}

/// A Windows 11 folder: a darker back panel with a raised tab, then a gradient
/// front face. `mark` is the white place glyph pinned to the front, if any.
fn folder(size: f32, top: &str, bottom: &str, back: &str, mark: Option<Ico>, p: Paint) -> El {
    let silhouette = Shape::new()
        .fill(
            vec![
                [1.0, 7.0],
                [1.0, 4.0],
                [8.5, 4.0],
                [10.5, 6.5],
                [23.0, 6.5],
                [23.0, 20.0],
                [1.0, 20.0],
            ],
            c(back),
        )
        .view_box(24.0, 24.0);
    let mut front = el()
        .absolute(0.0, size * 0.34)
        .size(size, size * 0.58)
        .radius(size * 0.09)
        .gradient(c(top), c(bottom));
    if let Some(which) = mark {
        front = front.center().child(ico(p, which, size * 0.42, Color::WHITE));
    }
    el().size(size, size)
        .child(canvas(silhouette).absolute(0.0, 0.0).size(size, size))
        .child(front)
}

fn yellow_folder(size: f32, p: Paint) -> El {
    folder(size, "#ffd66b", "#f0b232", "#d89427", None, p)
}

/// The compressed-archive folder: a yellow folder with a zipper down its face.
fn archive_folder(size: f32, p: Paint) -> El {
    let mut teeth = Shape::new();
    for i in 0..6 {
        let y = 9.5 + i as f32 * 1.6;
        let x = if i % 2 == 0 { 10.6 } else { 12.2 };
        teeth = teeth.fill(
            vec![[x, y], [x + 1.3, y], [x + 1.3, y + 1.1], [x, y + 1.1]],
            c("#a5761f"),
        );
    }
    teeth = teeth
        .fill(
            vec![[10.9, 18.6], [13.1, 18.6], [13.1, 20.6], [10.9, 20.6]],
            c("#8a6118"),
        )
        .view_box(24.0, 24.0);
    el().size(size, size)
        .child(yellow_folder(size, p))
        .child(canvas(teeth).absolute(0.0, 0.0).size(size, size))
}

/// Installers carry each application's own mark in Explorer; these are drawn
/// stand-ins keyed off the names in the reference captures, with a stable
/// geometric fallback for anything else.
fn app_glyph(name: &str, size: f32, p: Paint) -> El {
    let n = name.to_ascii_lowercase();
    let sh = if n.contains("firefox") {
        Shape::new()
            .fill(circle(12.0, 12.0, 9.5), c("#f08c1e"))
            .fill(circle(12.5, 12.5, 5.2), c("#3b6fd4"))
            .fill(circle(10.0, 9.0, 2.6), c("#ffd24d"))
    } else if n.contains("discord") {
        Shape::new()
            .fill(
                vec![[3.0, 4.0], [21.0, 4.0], [21.0, 20.0], [3.0, 20.0]],
                c("#5865f2"),
            )
            .fill(circle(9.0, 12.0, 1.8), Color::WHITE)
            .fill(circle(15.0, 12.0, 1.8), Color::WHITE)
            .fill(
                vec![[6.0, 15.0], [18.0, 15.0], [17.0, 18.0], [7.0, 18.0]],
                Color::WHITE,
            )
    } else if n.contains("git-") {
        Shape::new()
            .fill(
                vec![[12.0, 2.0], [22.0, 12.0], [12.0, 22.0], [2.0, 12.0]],
                c("#f05033"),
            )
            .line([9.0, 8.0], [9.0, 15.0], 1.4, LineCap::Round, Color::WHITE)
            .line([9.0, 11.0], [15.0, 11.0], 1.4, LineCap::Round, Color::WHITE)
            .line([15.0, 11.0], [15.0, 14.0], 1.4, LineCap::Round, Color::WHITE)
            .fill(circle(9.0, 7.0, 1.7), Color::WHITE)
            .fill(circle(15.0, 15.5, 1.7), Color::WHITE)
    } else if n.contains("node") {
        Shape::new()
            .fill(
                vec![[12.0, 2.0], [21.0, 7.0], [21.0, 17.0], [12.0, 22.0], [3.0, 17.0], [3.0, 7.0]],
                c("#3c873a"),
            )
            .stroke_with(
                vec![[12.0, 6.0], [17.5, 9.0], [17.5, 15.0], [12.0, 18.0], [6.5, 15.0], [6.5, 9.0]],
                true,
                1.4,
                LineCap::Round,
                Color::WHITE,
            )
    } else if n.contains("warp") {
        Shape::new()
            .fill(circle(12.0, 12.0, 9.5), c("#f2f2f2"))
            .fill(
                vec![[7.0, 16.0], [13.0, 7.0], [17.0, 7.0], [11.0, 16.0]],
                c("#1b1b1b"),
            )
    } else if n.contains("brisk") {
        Shape::new()
            .fill(circle(12.0, 12.0, 9.5), c("#1fae9b"))
            .fill(
                vec![[13.5, 5.0], [8.0, 13.0], [11.5, 13.0], [10.5, 19.0], [16.0, 11.0], [12.5, 11.0]],
                Color::WHITE,
            )
    } else if n.contains("workbuddy") {
        Shape::new()
            .fill(
                vec![[3.0, 3.0], [21.0, 3.0], [21.0, 21.0], [3.0, 21.0]],
                c("#22b07d"),
            )
            .stroke(
                vec![[6.5, 8.0], [9.0, 16.0], [12.0, 10.0], [15.0, 16.0], [17.5, 8.0]],
                1.8,
                Color::WHITE,
            )
    } else if n.contains("vencord") {
        Shape::new()
            .fill(circle(12.0, 12.0, 9.5), c("#b48cf2"))
            .stroke(vec![[7.5, 8.0], [12.0, 16.0], [16.5, 8.0]], 2.0, Color::WHITE)
    } else if n.contains("windowsdesktop") {
        Shape::new()
            .fill(vec![[3.0, 3.0], [11.0, 3.0], [11.0, 11.0], [3.0, 11.0]], c("#0078d4"))
            .fill(vec![[13.0, 3.0], [21.0, 3.0], [21.0, 11.0], [13.0, 11.0]], c("#0078d4"))
            .fill(vec![[3.0, 13.0], [11.0, 13.0], [11.0, 21.0], [3.0, 21.0]], c("#0078d4"))
            .fill(vec![[13.0, 13.0], [21.0, 13.0], [21.0, 21.0], [13.0, 21.0]], c("#0078d4"))
    } else if n.contains("bootstrap") || n.contains("bloxstrap") {
        Shape::new()
            .fill(
                vec![[3.0, 3.0], [21.0, 3.0], [21.0, 21.0], [3.0, 21.0]],
                c("#7952b3"),
            )
            .fill(vec![[8.0, 7.0], [13.0, 7.0], [13.0, 11.0], [8.0, 11.0]], Color::WHITE)
            .fill(vec![[8.0, 13.0], [15.0, 13.0], [15.0, 17.0], [8.0, 17.0]], Color::WHITE)
    } else if n.contains("heroic") {
        Shape::new()
            .fill(circle(12.0, 12.0, 9.5), c("#8b5cf6"))
            .fill(vec![[12.0, 5.0], [16.0, 15.0], [12.0, 13.0], [8.0, 15.0]], Color::WHITE)
            .fill(vec![[10.5, 16.0], [13.5, 16.0], [12.0, 19.5]], c("#ffd24d"))
    } else if n.contains("anker") {
        Shape::new()
            .fill(circle(12.0, 12.0, 9.5), c("#2fa8e0"))
            .stroke_with(circle(12.0, 8.0, 2.2), true, 1.5, LineCap::Round, Color::WHITE)
            .line([12.0, 10.0], [12.0, 17.0], 1.5, LineCap::Round, Color::WHITE)
            .stroke(vec![[7.5, 13.0], [7.5, 17.0], [16.5, 17.0], [16.5, 13.0]], 1.5, Color::WHITE)
    } else if n.contains("fdm") {
        Shape::new()
            .fill(circle(12.0, 12.0, 9.5), c("#3b82c4"))
            .line([12.0, 6.0], [12.0, 14.0], 1.8, LineCap::Round, Color::WHITE)
            .stroke(vec![[8.5, 11.0], [12.0, 14.5], [15.5, 11.0]], 1.8, Color::WHITE)
            .line([7.5, 17.5], [16.5, 17.5], 1.8, LineCap::Round, Color::WHITE)
    } else {
        let base = c(app_color(name));
        let h = name.bytes().fold(0u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32));
        let body = Shape::new().fill(
            vec![[3.0, 3.0], [21.0, 3.0], [21.0, 21.0], [3.0, 21.0]],
            base,
        );
        match h % 3 {
            0 => body.fill(circle(12.0, 12.0, 4.0), Color::WHITE),
            1 => body.fill(vec![[12.0, 6.0], [18.0, 17.0], [6.0, 17.0]], Color::WHITE),
            _ => body
                .fill(vec![[7.0, 7.0], [17.0, 7.0], [17.0, 10.0], [7.0, 10.0]], Color::WHITE)
                .fill(vec![[7.0, 13.0], [14.0, 13.0], [14.0, 16.0], [7.0, 16.0]], Color::WHITE),
        }
    };
    let _ = p;
    canvas(sh.view_box(24.0, 24.0)).size(size, size)
}

/// A generic document page with a folded corner and a kind-coloured mark.
fn page_glyph(kind: Kind, size: f32) -> El {
    let paper = c("#f4f4f4");
    let fold = c("#c9c9c9");
    let mut sh = Shape::new()
        .fill(
            vec![[5.0, 1.0], [14.0, 1.0], [19.0, 6.0], [19.0, 23.0], [5.0, 23.0]],
            paper,
        )
        .fill(vec![[14.0, 1.0], [14.0, 6.0], [19.0, 6.0]], fold);
    sh = match kind {
        Kind::Pdf => sh
            .fill(vec![[5.0, 14.0], [19.0, 14.0], [19.0, 20.0], [5.0, 20.0]], c("#d94848"))
            .line([7.0, 9.0], [15.0, 9.0], 1.2, LineCap::Round, c("#9a9a9a"))
            .line([7.0, 11.5], [17.0, 11.5], 1.2, LineCap::Round, c("#9a9a9a")),
        Kind::Code => sh
            .stroke(vec![[10.0, 10.0], [7.5, 13.0], [10.0, 16.0]], 1.4, c("#2f6fd0"))
            .stroke(vec![[14.0, 10.0], [16.5, 13.0], [14.0, 16.0]], 1.4, c("#2f6fd0")),
        Kind::Sheet => sh
            .fill(vec![[7.0, 9.0], [17.0, 9.0], [17.0, 18.0], [7.0, 18.0]], c("#1f8f4e"))
            .line([10.5, 9.0], [10.5, 18.0], 1.0, LineCap::Butt, paper)
            .line([14.0, 9.0], [14.0, 18.0], 1.0, LineCap::Butt, paper)
            .line([7.0, 12.5], [17.0, 12.5], 1.0, LineCap::Butt, paper)
            .line([7.0, 15.5], [17.0, 15.5], 1.0, LineCap::Butt, paper),
        Kind::Slides => sh
            .fill(circle(12.0, 13.0, 4.5), c("#e0642a"))
            .fill(vec![[12.0, 13.0], [12.0, 8.5], [16.5, 13.0]], paper),
        Kind::Image => sh
            .fill(circle(9.5, 9.5, 1.6), c("#f0b232"))
            .fill(vec![[6.0, 18.0], [10.5, 12.0], [14.0, 16.0], [16.0, 13.5], [18.0, 18.0]], c("#2fa8e0")),
        Kind::Video => sh
            .fill(vec![[7.0, 9.0], [17.0, 9.0], [17.0, 18.0], [7.0, 18.0]], c("#3a3f4a"))
            .fill(vec![[10.5, 11.0], [14.5, 13.5], [10.5, 16.0]], c("#8b5cf6")),
        Kind::Audio => sh
            .fill(circle(9.0, 16.0, 2.4), c("#e0518c"))
            .line([11.4, 16.0], [11.4, 8.0], 1.4, LineCap::Round, c("#e0518c"))
            .line([11.4, 8.0], [16.0, 9.5], 1.4, LineCap::Round, c("#e0518c")),
        Kind::Document => sh
            .line([7.0, 9.0], [17.0, 9.0], 1.2, LineCap::Round, c("#2f6fd0"))
            .line([7.0, 12.0], [17.0, 12.0], 1.2, LineCap::Round, c("#9a9a9a"))
            .line([7.0, 15.0], [17.0, 15.0], 1.2, LineCap::Round, c("#9a9a9a"))
            .line([7.0, 18.0], [13.0, 18.0], 1.2, LineCap::Round, c("#9a9a9a")),
        _ => sh
            .line([7.0, 9.0], [17.0, 9.0], 1.2, LineCap::Round, c("#9a9a9a"))
            .line([7.0, 12.0], [17.0, 12.0], 1.2, LineCap::Round, c("#9a9a9a"))
            .line([7.0, 15.0], [14.0, 15.0], 1.2, LineCap::Round, c("#9a9a9a")),
    };
    canvas(sh.view_box(24.0, 24.0)).size(size, size)
}

/// The 7-Zip shell mark the captures show for ZIP files: a white page, black 7z.
fn seven_zip(size: f32) -> El {
    let sh = Shape::new()
        .fill(
            vec![[4.0, 1.0], [15.0, 1.0], [20.0, 6.0], [20.0, 23.0], [4.0, 23.0]],
            c("#f4f4f4"),
        )
        .fill(vec![[15.0, 1.0], [15.0, 6.0], [20.0, 6.0]], c("#c9c9c9"))
        .view_box(24.0, 24.0);
    el().size(size, size)
        .child(canvas(sh).absolute(0.0, 0.0).size(size, size))
        .child(
            text("7z")
                .font(TextStyle::new(size * 0.42, 700.0))
                .color(c("#1b1b1b"))
                .absolute(size * 0.22, size * 0.34),
        )
}

/// Synthetic stand-ins for the five screenshot thumbnails in the reference
/// capture, drawn as tiny scenes so the grid and preview read as real previews.
fn screenshot_thumb(index: usize, w: f32, h: f32) -> El {
    let mut sh = Shape::new();
    match index % 5 {
        0 => {
            sh = sh
                .fill(vec![[0.0, 0.0], [90.0, 0.0], [90.0, 72.0], [0.0, 72.0]], c("#c9ccd1"))
                .fill(vec![[10.0, 12.0], [80.0, 12.0], [80.0, 62.0], [10.0, 62.0]], c("#f4f5f7"))
                .fill(vec![[10.0, 12.0], [80.0, 12.0], [80.0, 20.0], [10.0, 20.0]], c("#e2e5ea"))
                .fill(circle(15.0, 16.0, 1.6), c("#d94848"))
                .fill(vec![[16.0, 28.0], [60.0, 28.0], [60.0, 31.0], [16.0, 31.0]], c("#b9bec7"))
                .fill(vec![[16.0, 36.0], [72.0, 36.0], [72.0, 39.0], [16.0, 39.0]], c("#cdd2d9"))
                .fill(vec![[16.0, 44.0], [50.0, 44.0], [50.0, 47.0], [16.0, 47.0]], c("#cdd2d9"));
        }
        1 => {
            sh = sh
                .fill(vec![[0.0, 0.0], [90.0, 0.0], [90.0, 72.0], [0.0, 72.0]], c("#0d1015"))
                .fill(vec![[62.0, 0.0], [90.0, 0.0], [90.0, 72.0], [62.0, 72.0]], c("#151b26"))
                .fill(circle(76.0, 20.0, 9.0), c("#1e2735"))
                .fill(vec![[8.0, 8.0], [56.0, 8.0], [56.0, 12.0], [8.0, 12.0]], c("#e8ecf2"))
                .fill(vec![[8.0, 16.0], [40.0, 16.0], [40.0, 18.5], [8.0, 18.5]], c("#5d6672"));
            for i in 0..4 {
                let y = 24.0 + i as f32 * 8.0;
                sh = sh
                    .fill(circle(10.0, y + 1.5, 1.8), c("#3fbf6f"))
                    .fill(vec![[15.0, y], [48.0, y], [48.0, y + 2.5], [15.0, y + 2.5]], c("#8b93a0"))
                    .fill(vec![[15.0, y + 3.5], [36.0, y + 3.5], [36.0, y + 5.0], [15.0, y + 5.0]], c("#4a525e"));
            }
            sh = sh.fill(vec![[24.0, 60.0], [52.0, 60.0], [52.0, 67.0], [24.0, 67.0]], c("#2f6fd0"));
        }
        2 => {
            sh = sh
                .fill(vec![[0.0, 0.0], [90.0, 0.0], [90.0, 72.0], [0.0, 72.0]], c("#101318"))
                .fill(vec![[10.0, 26.0], [80.0, 26.0], [80.0, 46.0], [10.0, 46.0]], c("#1c222c"))
                .fill(vec![[16.0, 32.0], [56.0, 32.0], [56.0, 35.0], [16.0, 35.0]], c("#d5dae2"))
                .fill(vec![[16.0, 39.0], [44.0, 39.0], [44.0, 41.5], [16.0, 41.5]], c("#5d6672"));
        }
        3 => {
            sh = sh
                .fill(vec![[0.0, 0.0], [90.0, 0.0], [90.0, 72.0], [0.0, 72.0]], c("#0e1218"))
                .fill(vec![[0.0, 0.0], [18.0, 0.0], [18.0, 72.0], [0.0, 72.0]], c("#161c26"))
                .fill(circle(26.0, 10.0, 2.2), c("#2fa8e0"))
                .fill(circle(34.0, 10.0, 2.2), c("#8b5cf6"))
                .fill(circle(42.0, 10.0, 2.2), c("#3fbf6f"));
            for i in 0..6 {
                let y = 20.0 + i as f32 * 7.0;
                let w = 30.0 + ((i * 17) % 26) as f32;
                sh = sh.fill(vec![[24.0, y], [24.0 + w, y], [24.0 + w, y + 2.4], [24.0, y + 2.4]], c("#6b7482"));
            }
        }
        _ => {
            sh = sh.fill(vec![[0.0, 0.0], [90.0, 0.0], [90.0, 72.0], [0.0, 72.0]], c("#0c0f14"));
            for i in 0..8 {
                let y = 8.0 + i as f32 * 7.0;
                let w = 24.0 + ((i * 23) % 40) as f32;
                let ink = if i % 3 == 0 { c("#3fbf6f") } else { c("#7d8590") };
                sh = sh.fill(vec![[8.0, y], [8.0 + w, y], [8.0 + w, y + 2.4], [8.0, y + 2.4]], ink);
            }
        }
    }
    canvas(sh.view_box(90.0, 72.0)).size(w, h)
}

fn file_glyph(e: &Entry, p: Paint, size: f32) -> El {
    if e.is_dir {
        // A Seafile library carries whose it is, or a padlock, on its face.
        let mark = cloudui::library_glyph(&e.type_label);
        return folder(size, "#ffd66b", "#f0b232", "#d89427", mark, p);
    }
    match e.kind {
        Kind::App => app_glyph(&e.name, size, p),
        Kind::Archive => {
            if e.name.to_ascii_lowercase().ends_with(".zip") {
                seven_zip(size)
            } else {
                archive_folder(size, p)
            }
        }
        Kind::Image if e.fixture => {
            let idx = e.name.rsplit(' ').next().and_then(|t| t.parse::<usize>().ok());
            match idx {
                Some(_) => {
                    let at = ["095523", "103957", "104522", "111606", "111619"]
                        .iter()
                        .position(|t| e.name.ends_with(t))
                        .unwrap_or(0);
                    screenshot_thumb(at, size, size * 0.8)
                }
                None => page_glyph(Kind::Image, size),
            }
        }
        kind => page_glyph(kind, size),
    }
}

// ----------------------------------------------------- icons & previews ----

/// Rune's cross-platform image decoder, shared app-wide. A decoded image's Pixels
/// self-wake the windows showing it, so a no-op waker is enough to stream previews.
fn image_cache() -> &'static ImageCache {
    static CACHE: std::sync::OnceLock<ImageCache> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| ImageCache::new(std::sync::Arc::new(|| {})))
}

/// Folders share one icon; executables/icon files key by path (their own icon);
/// everything else keys by extension (its default-app/type icon).
fn icon_key(e: &Entry) -> String {
    if e.is_dir {
        return "folder".into();
    }
    let ext = Path::new(&e.path)
        .extension()
        .and_then(|x| x.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if matches!(ext.as_str(), "exe" | "ico" | "lnk" | "scr" | "dll" | "icl" | "cpl") {
        format!("file:{}", e.path)
    } else if ext.is_empty() {
        "file:none".into()
    } else {
        format!("ext:{ext}")
    }
}

/// Where a drive file's icon comes from: its kept copy once it has one (so an
/// app shows its own icon), else its type by extension, as Explorer shows a
/// file it has not read. Folders and Google's own documents keep their drawn
/// marks. Returns the cache key, the path, and whether to go by type alone.
fn cloud_icon_source(s: &App, e: &Entry) -> Option<(String, String, bool)> {
    if e.is_dir || e.type_label.starts_with("Google ") {
        return None;
    }
    let loc = cloud::Loc::parse(&e.path)?;
    let copy = cloud::cache::copy_path(&s.cloud.cache_root, &loc);
    let ext = Path::new(&e.name).extension().and_then(|x| x.to_str()).unwrap_or("").to_ascii_lowercase();
    if copy.is_file() {
        let path = copy.to_string_lossy().into_owned();
        let own = matches!(ext.as_str(), "exe" | "ico" | "lnk" | "scr" | "dll" | "icl" | "cpl");
        let key = if own { format!("file:{path}") } else if ext.is_empty() { "file:none".into() } else { format!("ext:{ext}") };
        return Some((key, path, false));
    }
    if cfg!(windows) {
        let key = if ext.is_empty() { "type:none".into() } else { format!("type:{ext}") };
        return Some((key, e.name.clone(), true));
    }
    None
}

/// The entry's real shell icon at `size`, falling back to the drawn glyph when the
/// platform supplies none (or the path is only a fixture). A cache miss queues
/// the extraction on the icon worker and draws the glyph meanwhile; `poll`
/// drains the answer and the rebuilt row swaps the glyph for the real icon.
fn entry_icon(s: &App, e: &Entry, p: Paint, size: f32) -> El {
    let icon = entry_icon_plain(s, e, p, size);
    match cloudui::badge_of(s, Path::new(&e.path)) {
        Some(badge) if !s.cloud.syncs.is_empty() => sync_badge(icon, badge, p, size),
        _ => icon,
    }
}

/// A small mark on the corner of a synced file's icon: in step, waiting, or a conflict copy.
fn sync_badge(icon: El, badge: cloudui::Badge, p: Paint, size: f32) -> El {
    let d = (size * 0.45).clamp(9.0, 16.0);
    let (fill, mark) = match badge {
        cloudui::Badge::Synced => (c("#3fbf6f"), Some(Ico::Check)),
        cloudui::Badge::Waiting => (c("#3b9bdd"), Some(Ico::Refresh)),
        cloudui::Badge::Conflict => (c("#e8912d"), None),
    };
    let mut dot = el().absolute(-1.0, size - d + 1.0).size(d, d).radius(d / 2.0).fill(fill).border(1.0, p.content).center();
    dot = match mark {
        Some(m) => dot.child(ico(p, m, d * 0.7, Color::WHITE)),
        None => dot.child(text("!").font(CAPTION).color(Color::WHITE)),
    };
    el().size(size, size).child(icon).child(dot)
}

fn entry_icon_plain(s: &App, e: &Entry, p: Paint, size: f32) -> El {
    let (key, path, by_type) = if cloud::is_cloud(&e.path) {
        match cloud_icon_source(s, e) {
            Some(source) => source,
            None => return file_glyph(e, p, size),
        }
    } else {
        (icon_key(e), e.path.clone(), false)
    };
    let pixels = {
        let mut cache = s.icon_cache.borrow_mut();
        if let Some(px) = cache.get(&key) {
            px.clone()
        } else {
            let px = Pixels::new();
            cache.insert(key.clone(), px.clone());
            s.icons_pending.set(s.icons_pending.get() + 1);
            let _ = s.icon_tx.send(IconJob {
                key,
                path,
                is_dir: e.is_dir,
                by_type,
                px: (size.ceil() as u32).max(32),
            });
            px
        }
    };
    if pixels.size() == (0, 0) {
        return file_glyph(e, p, size);
    }
    el().size(size, size).pixels(&pixels)
}

/// Land finished extractions in the icon cache; true to rebuild rows with them.
fn drain_icons(s: &App) -> bool {
    let mut changed = false;
    while let Ok(done) = s.icon_rx.try_recv() {
        s.icons_pending.set(s.icons_pending.get().saturating_sub(1));
        if let Some((w, h, rgba)) = done.picture
            && let Some(px) = s.icon_cache.borrow().get(&done.key)
        {
            px.set(w, h, rgba);
            changed = true;
        }
    }
    changed
}

/// Watch exactly the folder on screen. One watch per window: navigating,
/// switching tabs or entering search replaces it; Quick Access and This PC have
/// no folder behind them, so nothing is watched there.
fn sync_watch(s: &mut App) {
    let wanted = if s.searching {
        None
    } else {
        match s.view {
            View::Files | View::Gallery => Some(s.root.clone()),
            _ => None,
        }
    };
    if wanted == s.watch_path {
        return;
    }
    s.watch = None;
    s.watch_rx = None;
    s.watch_path = wanted.clone();
    s.pending_refresh = None;
    let (Some(path), Some(wake)) = (wanted, s.waker.clone()) else { return };
    let (handle, rx) = watch::spawn(path, wake);
    s.watch = Some(handle);
    s.watch_rx = Some(rx);
}

/// Swap a watched folder's new listing in without disturbing the person:
/// selection, focus and anchor follow their paths, and the scroll stays put.
fn apply_refresh(s: &mut App, msg: watch::Refreshed) {
    // The Gallery shows a swept library under date headers, not the folder's own
    // listing: a plain rescan of Pictures would swap that grid for the flat list
    // it sits above, every time a photo anywhere under it appeared.
    if s.view == View::Gallery {
        refresh_gallery(s);
        return;
    }
    if s.view != View::Files {
        // Quick Access, This PC and the bin draw from their own state. A watch
        // answer for the folder behind them must not replace their listing.
        return;
    }
    let path_of = |i: usize| s.entries.get(i).map(|e| e.path.clone());
    let selected: Vec<String> = s.selected.iter().filter_map(|&i| path_of(i)).collect();
    let focused = s.focused.and_then(path_of);
    let anchor = s.anchor.and_then(path_of);
    s.entries = msg.entries;
    s.scan_ms = msg.scan_ms;
    refresh_visible(s);
    let index_of = |p: &String| s.entries.iter().position(|e| &e.path == p);
    s.selected = selected.iter().filter_map(index_of).collect();
    s.focused = focused.as_ref().and_then(index_of);
    s.anchor = anchor.as_ref().and_then(index_of);
    update_selection_detail(s);
}

/// A restored tab shows its saved listing instantly, but that snapshot missed
/// everything that happened while another tab was on screen — a paste from
/// that tab, another program's writes. Rescan off the UI thread and let the
/// seamless apply swap the news in without moving the scroll or selection.
fn rescan_restored(s: &mut App) {
    if s.view == View::Gallery {
        // Rebuilt rather than rescanned, for the reason `apply_refresh` gives.
        refresh_gallery(s);
        return;
    }
    if s.view != View::Files {
        return;
    }
    let path = s.root.clone();
    let tx = s.rescan_tx.clone();
    let wake = s.waker.clone();
    let _ = std::thread::Builder::new().name("lyre-rescan".into()).spawn(move || {
        let (entries, scan_ms) = scan(&path);
        if tx.send(watch::Refreshed { path, entries, scan_ms }).is_ok()
            && let Some(wake) = wake
        {
            wake();
        }
    });
}

/// Drain finished rescans. An inline rename owns its row, and a search owns the
/// list: hold the refresh until the editor closes or the search clears rather
/// than pulling either out from under the person.
fn drain_watch(s: &mut App) -> bool {
    let mut msgs = Vec::new();
    if let Some(rx) = &s.watch_rx {
        while let Ok(msg) = rx.try_recv() {
            msgs.push(msg);
        }
    }
    while let Ok(msg) = s.rescan_rx.try_recv() {
        msgs.push(msg);
    }
    let mut changed = false;
    let held = matches!(s.dialog, Some(Dialog::Rename { .. })) || s.searching;
    for msg in msgs {
        if msg.path != s.root {
            continue;
        }
        if held {
            s.pending_refresh = Some(msg);
        } else {
            apply_refresh(s, msg);
            changed = true;
        }
    }
    if !held
        && let Some(msg) = s.pending_refresh.take()
        && msg.path == s.root
    {
        apply_refresh(s, msg);
        changed = true;
    }
    changed
}

/// Whether an entry is a raster image worth decoding into a preview.
fn previewable(e: &Entry) -> bool {
    if e.is_dir || e.kind != Kind::Image {
        return false;
    }
    let ext = Path::new(&e.path)
        .extension()
        .and_then(|x| x.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "tif" | "tiff" | "avif" | "heic")
}

/// A decoded preview of an image file, cached by path and size. The handle is live:
/// it draws nothing until the decoder lands, then wakes the window showing it.
fn entry_thumb(s: &App, e: &Entry, px: u32) -> Image {
    let key = format!("{}:{px}", e.path);
    let mut cache = s.thumb_cache.borrow_mut();
    if let Some(img) = cache.get(&key) {
        return img.clone();
    }
    let img = image_cache().file(&e.path, px as f32, 1.0);
    cache.insert(key, img.clone());
    img
}

/// An image preview rect: the decoded picture fills it once ready, over a quiet
/// placeholder so the tile is never a hole while the decoder works.
fn thumb_rect(s: &App, e: &Entry, p: Paint, w: f32, h: f32, px: u32) -> El {
    let img = entry_thumb(s, e, px);
    el().size(w, h)
        .radius(3.0)
        .fill(p.thumb_bg)
        .child(el().absolute(0.0, 0.0).size(w, h).center().child(file_glyph(e, p, h * 0.5)))
        .child(el().absolute(0.0, 0.0).size(w, h).radius(3.0).pixels_fit(img.pixels(), SurfaceFit::Fill))
}

/// The Windows 11 local-disk mark: the four-square logo over a grey drive.
fn drive_glyph(p: Paint, size: f32) -> El {
    let sh = Shape::new()
        .fill(vec![[2.0, 1.0], [9.0, 1.0], [9.0, 8.0], [2.0, 8.0]], c("#0078d4"))
        .fill(vec![[11.0, 1.0], [18.0, 1.0], [18.0, 8.0], [11.0, 8.0]], c("#0078d4"))
        .fill(vec![[2.0, 10.0], [9.0, 10.0], [9.0, 17.0], [2.0, 17.0]], c("#0078d4"))
        .fill(vec![[11.0, 10.0], [18.0, 10.0], [18.0, 17.0], [11.0, 17.0]], c("#0078d4"))
        .fill(vec![[3.0, 12.0], [21.0, 12.0], [23.0, 15.0], [1.0, 15.0]], c("#e4e8ed"))
        .fill(vec![[1.0, 15.0], [23.0, 15.0], [23.0, 21.0], [1.0, 21.0]], c("#b9c0c9"))
        .fill(vec![[1.0, 19.0], [23.0, 19.0], [23.0, 21.0], [1.0, 21.0]], c("#9aa1ab"))
        .fill(vec![[12.0, 16.5], [21.0, 16.5], [21.0, 17.8], [12.0, 17.8]], c("#6e7681"))
        .fill(circle(4.5, 17.2, 1.0), c("#3fbf6f"))
        .view_box(24.0, 24.0);
    let _ = p;
    canvas(sh).size(size, size)
}

/// Colourful place marks for the navigation rail and tab, matching the
/// captures: each place owns a hue, drawn as a small filled glyph.
fn place_glyph(index: usize, size: f32) -> El {
    let sh = match index {
        0 => Shape::new()
            .fill(vec![[2.0, 12.0], [12.0, 3.0], [22.0, 12.0], [19.0, 12.0], [19.0, 21.0], [5.0, 21.0], [5.0, 12.0]], c("#f5a623"))
            .fill(vec![[10.0, 14.0], [14.0, 14.0], [14.0, 21.0], [10.0, 21.0]], c("#c77f0a")),
        1 | 6 => Shape::new()
            .fill(vec![[2.0, 4.0], [22.0, 4.0], [22.0, 20.0], [2.0, 20.0]], c("#2fa8e0"))
            .fill(circle(8.0, 9.0, 1.8), Color::WHITE)
            .fill(vec![[4.0, 18.0], [10.0, 11.0], [14.0, 15.0], [17.0, 12.0], [21.0, 18.0]], Color::WHITE),
        // Quick Access: the folder the landing page gathers, with the star its
        // favorites are marked by.
        2 => Shape::new()
            .fill(vec![[2.0, 6.0], [9.0, 6.0], [11.0, 9.0], [22.0, 9.0], [22.0, 21.0], [2.0, 21.0]], c("#f5a623"))
            .fill(vec![[2.0, 10.0], [22.0, 10.0], [22.0, 21.0], [2.0, 21.0]], c("#ffc861"))
            .fill(star(12.0, 15.5, 5.4, 2.2), c("#2f6fd0")),
        3 | 9 => Shape::new()
            .fill(vec![[2.0, 3.0], [22.0, 3.0], [22.0, 16.0], [2.0, 16.0]], c("#3e9bdd"))
            .fill(vec![[3.0, 4.0], [21.0, 4.0], [21.0, 12.0], [3.0, 12.0]], c("#6cb8e8"))
            .fill(vec![[10.0, 16.0], [14.0, 16.0], [14.0, 19.0], [10.0, 19.0]], c("#8a939e"))
            .fill(vec![[7.0, 19.0], [17.0, 19.0], [17.0, 21.0], [7.0, 21.0]], c("#8a939e")),
        4 => Shape::new()
            .line([12.0, 3.0], [12.0, 13.0], 2.2, LineCap::Round, c("#1fae7c"))
            .stroke(vec![[7.0, 9.0], [12.0, 14.0], [17.0, 9.0]], 2.2, c("#1fae7c"))
            .stroke(vec![[4.0, 16.0], [4.0, 20.0], [20.0, 20.0], [20.0, 16.0]], 2.0, c("#1fae7c")),
        5 => Shape::new()
            .fill(vec![[5.0, 2.0], [14.0, 2.0], [19.0, 7.0], [19.0, 22.0], [5.0, 22.0]], c("#8fa6bc"))
            .fill(vec![[14.0, 2.0], [14.0, 7.0], [19.0, 7.0]], c("#b9c9d9"))
            .line([8.0, 11.0], [16.0, 11.0], 1.4, LineCap::Round, Color::WHITE)
            .line([8.0, 14.5], [16.0, 14.5], 1.4, LineCap::Round, Color::WHITE)
            .line([8.0, 18.0], [13.0, 18.0], 1.4, LineCap::Round, Color::WHITE),
        7 => Shape::new()
            .fill(circle(12.0, 12.0, 10.0), c("#e8734a"))
            .fill(circle(9.0, 16.0, 2.4), Color::WHITE)
            .line([11.4, 16.0], [11.4, 7.0], 1.6, LineCap::Round, Color::WHITE)
            .line([11.4, 7.0], [17.0, 8.8], 1.6, LineCap::Round, Color::WHITE),
        // Recycle Bin: a lidded bin with a small mark above it.
        11 => Shape::new()
            .line([5.0, 7.0], [19.0, 7.0], 1.8, LineCap::Round, c("#8a939e"))
            .stroke(vec![[7.0, 7.0], [8.5, 20.0], [15.5, 20.0], [17.0, 7.0]], 1.8, c("#8a939e"))
            .line([10.0, 11.0], [10.0, 17.0], 1.4, LineCap::Round, c("#8a939e"))
            .line([14.0, 11.0], [14.0, 17.0], 1.4, LineCap::Round, c("#8a939e"))
            .line([12.0, 3.0], [12.0, 6.0], 1.6, LineCap::Round, c("#3b9bdd")),
        10 => cloudui::cloud_shape(c("#3b9bdd"), c("#7cc4ee").alpha(0.6)),
        8 => Shape::new()
            .fill(vec![[2.0, 4.0], [22.0, 4.0], [22.0, 20.0], [2.0, 20.0]], c("#8b5cf6"))
            .fill(vec![[4.0, 6.0], [7.0, 6.0], [7.0, 8.0], [4.0, 8.0]], c("#c4a8f8"))
            .fill(vec![[4.0, 16.0], [7.0, 16.0], [7.0, 18.0], [4.0, 18.0]], c("#c4a8f8"))
            .fill(vec![[10.0, 8.0], [18.0, 12.0], [10.0, 16.0]], Color::WHITE),
        _ => Shape::new()
            .fill(circle(12.0, 10.0, 8.0), c("#3b9bdd"))
            .stroke_with(circle(12.0, 10.0, 8.0), true, 1.2, LineCap::Round, c("#7cc4ee"))
            .line([4.0, 10.0], [20.0, 10.0], 1.2, LineCap::Round, c("#7cc4ee"))
            .stroke(vec![[12.0, 2.0], [8.5, 10.0], [12.0, 18.0], [15.5, 10.0], [12.0, 2.0]], 1.2, c("#7cc4ee"))
            .fill(vec![[10.0, 18.0], [14.0, 18.0], [14.0, 21.0], [10.0, 21.0]], c("#8a939e"))
            .fill(vec![[7.0, 21.0], [17.0, 21.0], [17.0, 22.5], [7.0, 22.5]], c("#8a939e")),
    };
    canvas(sh.view_box(24.0, 24.0)).size(size, size)
}

// ----------------------------------------------------------------- view ----

fn os_backdrop_active(s: &App) -> bool {
    s.theme == theme::Theme::Custom
        && s.custom.fx_enabled
        && s.custom.backdrop != theme::BackdropStyle::Opaque
}

fn chrome_alpha(s: &App) -> f32 {
    match s.custom.backdrop {
        theme::BackdropStyle::Acrylic => 0.72,
        theme::BackdropStyle::Mica => 0.84,
        theme::BackdropStyle::Opaque => 1.0,
    }
}

fn chrome_fill(s: &App, base: Color) -> Color {
    if os_backdrop_active(s) {
        base.alpha(chrome_alpha(s))
    } else {
        base
    }
}

fn content_fill(s: &App, base: Color) -> Color {
    if os_backdrop_active(s) {
        base.alpha(0.92)
    } else {
        base
    }
}

fn with_chrome_material(el: El, s: &App) -> El {
    if cfg!(target_os = "macos") && os_backdrop_active(s) {
        let mat = match s.custom.backdrop {
            theme::BackdropStyle::Acrylic => rune::SystemMaterial::Popover,
            _ => rune::SystemMaterial::Glass,
        };
        el.system_material(mat)
    } else {
        el
    }
}

fn view(s: &App, cx: &mut Cx<App>) -> El {
    {
        static FIRST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
        if FIRST.swap(false, std::sync::atomic::Ordering::Relaxed)
            && let Some(start) = PROCESS_START.get()
        {
            timing("first view (since launch)", *start);
        }
    }
    let p = paint(s, cx.env().scale);
    s.scale.set(cx.env().scale);
    s.laid_out_window.set(s.rect_window.get());
    // The thumb is a window-level overlay driven by the Files viewport; when
    // that viewport is not mounted nothing refreshes it, so hide it here.
    if !matches!(s.view, View::Files | View::Remote) {
        s.scroll_vis.set(0.0);
    }
    col()
        .key("window")
        .w_full()
        .h_full()
        .fill(if os_backdrop_active(s) { Color::TRANSPARENT } else { p.title })
        .drawn_rect_into(&s.rect_window)
        .on_press(|s: &mut App| s.menu = None)
        .on_drop_files(|s: &mut App, files, _tx: &mut Tx| {
            // Platforms whose host delivers drops itself (Linux, macOS) land
            // here; Windows uses its own IDropTarget with the landing point.
            if !matches!(s.view, View::Files | View::Gallery) {
                return;
            }
            let (staged, skipped) = osdrag::stage_with_skipped(files);
            s.drop_staged.extend(staged.iter().cloned());
            osdrag::release_virtual(files);
            if skipped > 0 {
                s.notice = format!("{skipped} dragged item{} could not be prepared and were left out", if skipped == 1 { "" } else { "s" });
            }
            let target = s.root.clone();
            paste_into(s, staged, fileops::Mode::Copy, target);
        })
        .child(tab_strip(s, p))
        .child(address_row(s, p))
        .child(command_bar(s, p))
        .child(body(s, p))
        .child(picker_bar(s, p))
        .child(status_bar(s, p))
        .child(scroll_thumb(s, p))
        .child(drag_overlay(s, p))
        .child(tab_drag_overlay(s, p))
        .child(menu_overlay(s, p))
        .child(openwith_overlay(s, p))
        .child(custom_colors_overlay(s, p))
        .child(customize_dialog(s, p))
        .child(dialog_overlay(s, p))
        .child(cloudui::overlay(s, p))
}

/// The drawn scrollbar thumb. Its rect and visibility arrive from the scroll
/// viewport's `on_scroll_offset` through Live bindings, so scrolling never
/// re-runs the view; dragging it scrolls the viewport back.
fn scroll_thumb(s: &App, p: Paint) -> El {
    el().key("scroll-thumb")
        .pin(Some(0.0), Some(0.0), None, None)
        .size(6.0, 28.0)
        .live_rect(&s.scroll_thumb)
        .live_opacity(&s.scroll_vis)
        .radius(3.0)
        .fill(p.scroll_thumb)
        .hover(Color::WHITE.alpha(0.25))
        .cursor(rune::Cursor::Default)
        .on_drag(|s: &mut App, d: &mut rune::Drag, tx: &mut Tx| {
            let max = s.scroll_max.get();
            if max <= 0.0 {
                return;
            }
            match d.phase {
                Phase::Down => d.data = s.scroll_off.get(),
                Phase::Move => {
                    let track = s.scroll_track.get();
                    let thumb = s.scroll_thumb.get();
                    let range = (track[3] - thumb[3]).max(1.0);
                    let off = (d.data + d.dy / range * max).clamp(0.0, max);
                    tx.scroll_to_instant("viewport", 0.0, off);
                }
                Phase::Up => {}
            }
        })
}

/// One tab in the strip: its place mark, name and close button. The active tab
/// is filled; the others are transparent until hovered.
fn tab_button(s: &App, p: Paint, index: usize, tab: &Tab) -> El {
    let active = index == s.active_tab;
    // The showing tab is drawn from the live state, never from its snapshot.
    // A snapshot is only taken when the tab is left, opened or closed, so a tab
    // that navigated kept the name and icon it was opened at: the strip said
    // Quick Access while the window showed Desktop.
    let (name, view, root) = if active {
        (s.tab.clone(), s.view, s.root.as_path())
    } else {
        (tab.name.clone(), tab.view, tab.root.as_path())
    };
    let glyph = place_of(view, root).index();
    let b = row()
        .key(format!("tab-{index}"))
        .on_drop_files(move |s: &mut App, files, tx: &mut Tx| {
            take_drop(s, Some(DropTarget::Tab(index)), files, tx);
        })
        .h(TAB_ITEM_H)
        .w(180.0)
        .corners([8.0, 8.0, 0.0, 0.0])
        .fill(if active {
            if os_backdrop_active(s) { p.tab.alpha(0.88) } else { p.tab }
        } else if drop_hot(s, &format!("tab-{index}")) {
            p.hover
        } else {
            Color::TRANSPARENT
        })
        .hover(if active { Color::TRANSPARENT } else { p.hover })
        .pl(12.0)
        .pr(6.0)
        .gap(8.0)
        .items_center()
        .child(place_glyph(glyph, 16.0))
        .child(
            text(name.as_str())
                .font(CAPTION)
                .color(p.text)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(
            el().key(format!("tab-close-{index}"))
                .size(22.0, 22.0)
                .radius(4.0)
                .hover(p.hover)
                .center()
                .child(ico(p, Ico::Close, 11.0, p.secondary))
                .help("Close tab")
                .on_press(move |s: &mut App| close_tab_at(s, index)),
        );
    // Lifted out of the strip, the tab leaves a faded copy behind until it lands.
    let lifted = s.tab_drag.as_ref().is_some_and(|d| d.moved && d.index == index && s.tabs.len() > 1);
    let b = b.opacity(if lifted { 0.4 } else { 1.0 });
    // An Open or Save dialog is one window answering one app: its tabs stay put.
    let b = if s.pick.is_none() {
        b.on_drag(move |s: &mut App, d: &mut rune::Drag, tx: &mut Tx| tab_drag(s, index, d, tx))
    } else {
        b
    };
    // Alt+click closes, as it does in a browser; a plain click switches.
    b.on_press_tx(move |s: &mut App, tx: &mut Tx| tab_pressed(s, index, tx.mods().alt))
}

/// A tab held by the pointer in the strip.
#[derive(Clone, Debug)]
struct TabDrag {
    index: usize,
    /// Where the pointer took the tab, in the tab's own points.
    grab: [f32; 2],
    /// The pointer now, in window points.
    at: [f32; 2],
    /// The pointer and the window's place at the press, in desktop pixels: a
    /// window's only tab carries the window itself.
    press_screen: Option<(i32, i32)>,
    window_origin: Option<(i32, i32)>,
    /// Past the few points that tell a drag from a click.
    moved: bool,
    /// Pulled far enough off the strip to leave it.
    torn: bool,
    /// Over another Lyre window's strip: its key and the slot it would land in.
    over: Option<(String, usize)>,
}

const TAB_W: f32 = 180.0;
const TAB_GAP: f32 = 2.0;
const TAB_STRIP_PAD: f32 = 8.0;
/// How far past the strip a tab is pulled before it leaves it.
const TAB_TEAR: f32 = 36.0;

/// The slot a tab let go at `x` of a strip lands in, among `count` tabs.
fn tab_slot_at(x: f32, count: usize) -> usize {
    let pitch = TAB_W + TAB_GAP;
    let slot = ((x - TAB_STRIP_PAD) / pitch + 0.5).floor().max(0.0);
    (slot as usize).min(count)
}

/// Whether a window point is on the strip, or near enough that a tab let go
/// there stays in it.
fn on_tab_strip(at: [f32; 2], width: f32) -> bool {
    at[1] >= -TAB_TEAR && at[1] <= TAB_H + TAB_TEAR && at[0] >= -TAB_TEAR && at[0] <= width + TAB_TEAR
}

/// A tab dragged by its handle: along the strip it reorders, pulled off it it
/// opens in a window of its own, and over another Lyre window's strip it moves
/// there. A window's only tab carries the window, and dropped on another
/// window's strip it joins that window and this one closes.
fn tab_drag(s: &mut App, index: usize, d: &mut rune::Drag, tx: &mut Tx) {
    match d.phase {
        Phase::Down => {
            let window_origin =
                if s.tabs.len() == 1 { multiwin::placement(&s.window_key).map(|p| p.position) } else { None };
            s.tab_drag = Some(TabDrag {
                index,
                grab: [d.x, d.y],
                at: d.window_point(),
                press_screen: d.screen_point(),
                window_origin,
                moved: false,
                torn: false,
                over: None,
            });
        }
        Phase::Move => {
            let width = s.rect_window.get()[2];
            let lone = s.tabs.len() == 1;
            let key = s.window_key.clone();
            let Some(drag) = s.tab_drag.as_mut() else { return };
            if !drag.moved && d.dx * d.dx + d.dy * d.dy < 16.0 {
                return;
            }
            drag.moved = true;
            drag.at = d.window_point();
            let screen = d.screen_point();
            drag.over = screen
                .and_then(|point| multiwin::window_at(point, &key))
                .filter(|(_, local)| local[1] <= TAB_H + TAB_TEAR)
                .map(|(target, local)| (target, tab_slot_at(local[0], usize::MAX)));
            drag.torn = !on_tab_strip(drag.at, width);
            if lone
                && let (Some(origin), Some(press), Some(now)) = (drag.window_origin, drag.press_screen, screen)
            {
                multiwin::set_position(&key, (origin.0 + now.0 - press.0, origin.1 + now.1 - press.1));
            }
            multiwin::hover(drag.over.as_ref().map(|(target, slot)| (target.as_str(), *slot)));
        }
        Phase::Up => {
            multiwin::hover(None);
            let Some(drag) = s.tab_drag.take() else { return };
            let lone = s.tabs.len() == 1;
            if d.cancelled() {
                if lone && let Some(origin) = drag.window_origin {
                    multiwin::set_position(&s.window_key, origin);
                }
                return;
            }
            if !drag.moved || drag.index >= s.tabs.len() {
                return;
            }
            if let Some((target, slot)) = drag.over {
                let tab = detach_tab(s, drag.index);
                if multiwin::hand_tab(&target, tab.clone(), slot) {
                    if lone {
                        tx.close_window();
                    }
                    return;
                }
                // The window went while the tab was on its way: keep it here.
                if !lone {
                    s.tabs.push(tab);
                }
                return;
            }
            if lone {
                // The window moved with the tab.
                return;
            }
            if drag.torn {
                tear_out(s, drag.index, drag.grab, d.screen_point());
            } else {
                move_tab(s, drag.index, tab_slot_at(drag.at[0], s.tabs.len()));
            }
        }
    }
}

/// Take a tab out of the strip with its whole state, the showing one included.
/// The window's only tab stays where it is: the caller closes the window.
fn detach_tab(s: &mut App, index: usize) -> Tab {
    if index == s.active_tab {
        end_quick_filter(s);
        s.tabs[index] = capture_tab(s);
    }
    let tab = s.tabs[index].clone();
    if s.tabs.len() > 1 {
        close_tab_at(s, index);
    }
    tab
}

/// Move the tab at `from` to `slot`, counted among the tabs before the move.
fn move_tab(s: &mut App, from: usize, slot: usize) {
    if from >= s.tabs.len() {
        return;
    }
    let to = if slot > from { slot - 1 } else { slot }.min(s.tabs.len() - 1);
    if to == from {
        return;
    }
    let tab = s.tabs.remove(from);
    s.tabs.insert(to, tab);
    let active = s.active_tab;
    s.active_tab = if active == from {
        to
    } else if from < active && to >= active {
        active - 1
    } else if from > active && to <= active {
        active + 1
    } else {
        active
    };
}

/// Open the tab at `index` in a window of its own, placed so the tab sits
/// under the pointer where it was let go (`screen`, desktop pixels).
fn tear_out(s: &mut App, index: usize, grab: [f32; 2], screen: Option<(i32, i32)>) {
    let scale = s.scale.get().max(0.5);
    let size = frame::content_size();
    let tab = detach_tab(s, index);
    let position = screen.map(|(x, y)| {
        (
            x - ((TAB_STRIP_PAD + grab[0]) * scale).round() as i32,
            y - ((TAB_H - TAB_ITEM_H + grab[1]) * scale).round() as i32,
        )
    });
    let mut state = init_with(Some(tab));
    state.window_key = multiwin::next_key();
    rune::open_window(lyre_window(state.window_key.clone(), Some(state), position, size, false));
}

/// Tabs another window handed to this one (`multiwin::hand_tab`): each lands
/// at its slot and shows.
fn receive_tabs(s: &mut App) {
    s.incoming_slot = None;
    for (tab, slot) in multiwin::take_incoming(&s.window_key) {
        let slot = slot.min(s.tabs.len());
        s.tabs.insert(slot, tab);
        if slot <= s.active_tab {
            s.active_tab += 1;
        }
        switch_tab(s, slot);
    }
}

/// The dragged tab under the pointer, and the mark where it would land.
fn tab_drag_overlay(s: &App, p: Paint) -> El {
    let mark = |slot: usize| {
        let x = TAB_STRIP_PAD + slot as f32 * (TAB_W + TAB_GAP) - TAB_GAP / 2.0 - 1.0;
        el().key("tab-landing").absolute(x, TAB_H - TAB_ITEM_H + 4.0).size(2.0, TAB_ITEM_H - 8.0).radius(1.0).fill(p.accent)
    };
    if let Some(slot) = s.incoming_slot {
        return mark(slot.min(s.tabs.len()));
    }
    let Some(drag) = &s.tab_drag else { return el().key("tab-drag-none") };
    if !drag.moved || s.tabs.len() == 1 || drag.over.is_some() || drag.index >= s.tabs.len() {
        return el().key("tab-drag-none");
    }
    let (name, view, root) = if drag.index == s.active_tab {
        (s.tab.clone(), s.view, s.root.clone())
    } else {
        let tab = &s.tabs[drag.index];
        (tab.name.clone(), tab.view, tab.root.clone())
    };
    let chip = row()
        .key("tab-ghost")
        .absolute(drag.at[0] - drag.grab[0], drag.at[1] - drag.grab[1])
        .h(TAB_ITEM_H)
        .w(TAB_W)
        .radius(8.0)
        .fill(p.tab)
        .border(p.hair, p.field_line)
        .opacity(0.92)
        .pl(12.0)
        .pr(6.0)
        .gap(8.0)
        .items_center()
        .child(place_glyph(place_of(view, &root).index(), 16.0))
        .child(text(name.as_str()).font(CAPTION).color(p.text).grow(1.0).min_w(0.0).truncate());
    if drag.torn {
        return chip;
    }
    el().key("tab-drag").absolute(0.0, 0.0).child(mark(tab_slot_at(drag.at[0], s.tabs.len()))).child(chip)
}

/// A press on a tab: Alt closes it, anything else switches to it.
fn tab_pressed(s: &mut App, index: usize, alt: bool) {
    if alt {
        close_tab_at(s, index);
    } else {
        switch_tab(s, index);
    }
}

fn tab_index_from_path(s: &App, path: &str) -> Option<usize> {
    for seg in path.rsplit('/') {
        let idx = seg
            .strip_prefix("tab-close-")
            .or_else(|| seg.strip_prefix("tab-"))
            .and_then(|n| n.parse::<usize>().ok());
        if let Some(i) = idx.filter(|&i| i < s.tabs.len()) {
            return Some(i);
        }
    }
    None
}

/// Close the tab a press landed on, from the key path of the element under it.
/// True when a tab was there to close.
fn close_tab_at_path(s: &mut App, path: &str) -> bool {
    match tab_index_from_path(s, path) {
        Some(index) => {
            close_tab_at(s, index);
            true
        }
        None => false,
    }
}

fn tab_strip(s: &App, p: Paint) -> El {
    let mut strip = with_chrome_material(
        row()
            .key("tabs")
            .w_full()
            .h(TAB_H)
            .fill(chrome_fill(s, p.title))
            .items_end()
            .pl(8.0)
            .gap(2.0)
            // A borderless window has no system titlebar. This band is it: drag to
            // move, double press to zoom, and the drawn controls below to close.
            .window_drag(),
        s,
    );
    for (index, tab) in s.tabs.iter().enumerate() {
        strip = strip.child(tab_button(s, p, index, tab));
    }
    strip = strip
        .child(
            el().key("new-tab")
                .size(30.0, 30.0)
                .radius(4.0)
                .hover(p.hover)
                .center()
                .child(text("+").font(TextStyle::new(16.0, 400.0)).color(p.secondary))
                .help("New tab")
                .on_press(|s: &mut App| new_tab(s)),
        )
        .child(el().grow(1.0));
    let controls = [
        (Ico::Minimize, "win-min", "Minimize"),
        (Ico::Maximize, "win-max", "Maximize"),
        (Ico::Close, "win-close", "Close"),
    ];
    for (i, (which, key, tip)) in controls.iter().enumerate() {
        let close = i == 2;
        let zoomed = i == 1 && s.zoom;
        let glyph = if zoomed { Ico::Restore } else { *which };
        let label = if zoomed { "Restore" } else { *tip };
        strip = strip.child(
            el().key(*key)
                .size(46.0, TAB_H)
                .hover(if close { p.close_hover } else { p.hover })
                .center()
                .child(ico(p, glyph, 13.0, p.secondary))
                .help(label)
                .on_press_tx(move |s: &mut App, tx: &mut Tx| match i {
                    0 => frame::minimize(),
                    1 => s.zoom = frame::toggle_maximize(),
                    _ => tx.close_window(),
                }),
        );
    }
    strip
}

fn nav_button(p: Paint, which: Ico, key: &str, action: usize, enabled: bool, tip: &str) -> El {
    let ink = if enabled { p.secondary } else { p.disabled };
    el().key(key)
        .size(30.0, 30.0)
        .radius(4.0)
        .hover(p.hover)
        .press(p.press)
        .center()
        .child(ico(p, which, 15.0, ink))
        .help(tip)
        .disabled(!enabled)
        .on_press(move |s: &mut App| match action {
            0 => {
                go_back(s);
            }
            1 => {
                go_forward(s);
            }
            2 => go_up(s),
            // The address-bar refresh must take the same path as F5 and the
            // context menus; calling set_location directly sent virtual pages
            // to whatever folder was last on screen.
            _ => refresh_folder(s),
        })
}

/// The breadcrumb segments of the place on screen, each with the path it
/// opens. Virtual places offer their single label; a real root offers every
/// component, drive prefix included, with the prefix path it stands for.
fn crumb_segments(s: &App) -> Vec<(String, PathBuf)> {
    match s.view {
        View::QuickAccess => return vec![("Quick Access".into(), PathBuf::new())],
        View::ThisPc => return vec![("This PC".into(), PathBuf::new())],
        View::Gallery => return vec![("Gallery".into(), s.root.clone())],
        View::RecycleBin => return vec![("Recycle Bin".into(), PathBuf::new())],
        View::Cloud => return vec![("Cloud".into(), PathBuf::new())],
        View::Remote => return cloudui::crumbs(s),
        View::Files => {}
    }
    use std::path::Component;
    let mut prefix = PathBuf::new();
    let mut out = Vec::new();
    for part in s.root.components() {
        match part {
            Component::Prefix(p) => {
                prefix.push(p.as_os_str());
                prefix.push("\\");
                out.push((p.as_os_str().to_string_lossy().into_owned(), prefix.clone()));
            }
            Component::RootDir => {
                prefix.push(std::path::MAIN_SEPARATOR.to_string());
                // On Windows the root belongs to the drive prefix ("C:\"),
                // not to a crumb of its own.
                if !cfg!(windows) {
                    out.push(("/".into(), prefix.clone()));
                }
            }
            Component::Normal(n) => {
                prefix.push(n);
                out.push((n.to_string_lossy().into_owned(), prefix.clone()));
            }
            _ => {}
        }
    }
    out
}

/// A breadcrumb press: virtual places reload themselves, a real segment opens
/// the prefix path it names.
fn open_crumb(s: &mut App, path: PathBuf) {
    match s.view {
        View::QuickAccess => open_quick_access(s),
        View::ThisPc => navigate(s, 9),
        View::Gallery => go_gallery(s),
        View::RecycleBin => open_recycle_bin(s),
        View::Cloud => cloudui::open_cloud(s),
        View::Remote if path.as_os_str().is_empty() => cloudui::open_cloud(s),
        View::Files | View::Remote => go(s, path),
    }
}

/// Turn the bar into a path editor with the current path selected, as Ctrl+L
/// and a click on the empty field do in Explorer.
fn begin_address_edit(s: &mut App) {
    if s.address_edit.is_some() {
        return;
    }
    let draft = match s.view {
        View::Files | View::Gallery | View::Remote => s.root.to_string_lossy().into_owned(),
        _ => String::new(),
    };
    let mut edit = TextEdit::new(draft);
    edit.anchor = 0;
    edit.focus = edit.text.chars().count();
    edit.focused = true;
    s.search_edit.focused = false;
    s.menu = None;
    s.address_edit = Some(edit);
}

/// Enter in the address editor: open what was typed. Relative paths resolve
/// against the folder on screen; the places answer to their names, Home being
/// the home folder itself; a path that is not a folder keeps the editor open
/// with a notice.
fn commit_address(s: &mut App) {
    let Some(edit) = s.address_edit.take() else { return };
    let draft = edit.text.trim().trim_matches('"').to_string();
    if draft.is_empty() {
        return;
    }
    match draft.to_ascii_lowercase().as_str() {
        "home" => return open_home(s),
        "quick access" | "quickaccess" => return open_quick_access(s),
        "this pc" | "thispc" => return navigate(s, 9),
        "gallery" => return go_gallery(s),
        "cloud" => return cloudui::open_cloud(s),
        _ => {}
    }
    if cloud::is_cloud(&draft) {
        return go(s, PathBuf::from(&draft));
    }
    let path = if let Some(rest) = draft.strip_prefix('~') {
        match home_dir() {
            Some(home) => home.join(rest.trim_start_matches(['/', '\\'])),
            None => PathBuf::from(&draft),
        }
    } else {
        let typed = PathBuf::from(&draft);
        if typed.is_absolute() { typed } else { s.root.join(typed) }
    };
    if path == s.root && s.view == View::Files {
        return;
    }
    if path.is_dir() {
        go(s, path);
    } else {
        s.notice = format!("{} is not available here", draft);
        let mut edit = TextEdit::new(draft);
        edit.anchor = 0;
        edit.focus = edit.text.chars().count();
        edit.focused = true;
        s.address_edit = Some(edit);
    }
}

fn address_row(s: &App, p: Paint) -> El {
    let crumb = if let Some(edit) = &s.address_edit {
        row()
            .key("breadcrumb")
            .grow(1.0)
            .min_w(120.0)
            .h(FIELD_H)
            .radius(4.0)
            .fill(p.field)
            .border(p.hair, p.field_line)
            .px(10.0)
            .gap(6.0)
            .items_center()
            .child(ico(p, Ico::ThisPc, 15.0, p.secondary))
            .child(
                text_input(edit, UI_TEXT)
                    .key("address-edit")
                    .grow(1.0)
                    .min_w(0.0)
                    .single_line()
                    .color(p.text)
                    .placeholder("Enter a path", p.tertiary)
                    .on_edit(|s: &mut App| s.address_edit.as_mut().expect("address editing"))
                    .on_submit(|s: &mut App, _tx: &mut Tx| commit_address(s)),
            )
    } else {
        let segments = crumb_segments(s);
        // Deep paths keep their head and tail and fold the middle, as Explorer
        // does; the fold opens the editor with the whole path.
        // Keep each displayed crumb's index into the full segment list. The
        // fold is not a segment, and dropping on a displayed crumb must resolve
        // to that exact prefix — not to the same display position in the
        // unfolded list, which lands on a different folder when names repeat.
        let folded: Vec<Option<usize>> = if segments.len() > 5 {
            let mut v = vec![Some(0), None];
            v.extend((segments.len() - 3..segments.len()).map(Some));
            v
        } else {
            (0..segments.len()).map(Some).collect()
        };
        let mut bar = row()
            .key("breadcrumb")
            .grow(1.0)
            // The trail gives way first in a narrow window: the search field and
            // the navigation buttons have to stay reachable.
            .min_w(if narrow(s) { 80.0 } else { 120.0 })
            .h(FIELD_H)
            .radius(4.0)
            .fill(p.field)
            .border(p.hair, p.field_line)
            .px(10.0)
            .gap(6.0)
            .items_center()
            // A place draws its own mark ahead of its single crumb; a real
            // folder starts at the drive or the root, so it shows the machine.
            .child(match s.view {
                View::Files => ico(p, Ico::ThisPc, 15.0, p.secondary),
                _ => place_glyph(place_of(s.view, &s.root).index(), 15.0),
            });
        for &segment in folded.iter() {
            bar = bar.child(ico(p, Ico::ChevronRight, 10.0, p.tertiary));
            match segment {
                None => {
                    bar = bar.child(
                        el().key("crumb-fold")
                            .h(22.0)
                            .px(4.0)
                            .radius(3.0)
                            .hover(p.hover)
                            .center()
                            .child(text("…").font(UI_TEXT).color(p.secondary))
                            .help("Edit address")
                            .on_press(|s: &mut App| begin_address_edit(s)),
                    );
                }
                Some(si) => {
                    let (label, path) = &segments[si];
                    let tip = if path.as_os_str().is_empty() {
                        label.clone()
                    } else {
                        path.to_string_lossy().into_owned()
                    };
                    let path = path.clone();
                    let drop_path = path.clone();
                    bar = bar.child(
                        el().key(format!("crumb-{si}"))
                            .on_drop_files(move |s: &mut App, files, tx: &mut Tx| {
                                let t = (!drop_path.as_os_str().is_empty())
                                    .then(|| DropTarget::Folder(drop_path.clone()));
                                take_drop(s, t, files, tx);
                            })
                            .h(22.0)
                            .px(4.0)
                            .radius(3.0)
                            .fill(if drop_hot(s, &format!("crumb-{si}")) { p.hover } else { Color::TRANSPARENT })
                            .hover(p.hover)
                            .center()
                            .child(text(label.as_str()).font(UI_TEXT).color(p.text).truncate())
                            .help(tip)
                            .on_press(move |s: &mut App| open_crumb(s, path.clone())),
                    );
                }
            }
        }
        bar = bar.child(ico(p, Ico::ChevronRight, 10.0, p.tertiary));
        // The subfolder arrow is the first thing to go in a narrow window: a
        // trail that runs out of room would otherwise end past the field it is
        // drawn in.
        if matches!(s.view, View::Files | View::Gallery) && !narrow(s) {
            bar = bar.child(
                el().key("crumb-tail")
                    .size(22.0, 22.0)
                    .radius(3.0)
                    .hover(p.hover)
                    .center()
                    .drawn_rect_into(&s.rect_crumb_tail)
                    .child(ico(p, Ico::ChevronDown, 10.0, p.tertiary))
                    .help("Open a subfolder")
                    .on_press(|s: &mut App| {
                        s.tail_folders = fs::read_dir(&s.root)
                            .into_iter()
                            .flatten()
                            .flatten()
                            .filter(|e| e.path().is_dir())
                            .take(30)
                            .map(|e| {
                                (
                                    e.file_name().to_string_lossy().into_owned(),
                                    e.path().to_string_lossy().into_owned(),
                                )
                            })
                            .collect();
                        let r = s.rect_crumb_tail.get();
                        open_drop(s, DropMenu::Subfolders, r);
                    }),
            );
        }
        // The blank space right of the crumbs opens the editor, as a click on
        // the empty field does in Explorer.
        bar.child(el().grow(1.0).h_full().on_press(|s: &mut App| begin_address_edit(s)))
    };
    with_chrome_material(
        row()
            .key("address")
            .w_full()
            .h(ADDRESS_H)
            .fill(chrome_fill(s, p.toolbar))
            .px(10.0),
        s,
    )
        .gap(4.0)
        .items_center()
        .child(nav_button(p, Ico::Back, "back", 0, !s.history.is_empty(), "Back"))
        .child(nav_button(p, Ico::Forward, "forward", 1, !s.forward.is_empty(), "Forward"))
        .child(nav_button(p, Ico::Up, "up", 2, can_go_up(s), "Up"))
        .child(nav_button(p, Ico::Refresh, "refresh", 3, true, "Refresh"))
        .child(el().w(6.0))
        .child(crumb)
        .child(el().w(6.0))
        .child(
            row()
                .key("search")
                // The field takes a share of a narrow window rather than its
                // full width, which used to push it and everything after it
                // past the edge.
                .w(search_width(s))
                .h(FIELD_H)
                .radius(4.0)
                .fill(p.field)
                .border(p.hair, p.field_line)
                .px(10.0)
                .gap(6.0)
                .items_center()
                .child(
                    text_input(&s.search_edit, UI_TEXT)
                        .key("search-field")
                        .grow(1.0)
                        .min_w(0.0)
                        .single_line()
                        .color(p.text)
                        .placeholder(s.search.as_str(), p.tertiary)
                        .on_edit(|s: &mut App| &mut s.search_edit),
                )
                .child(ico(p, Ico::Search, 14.0, p.secondary)),
        )
}

/// How wide the search field is: what it always was, or a share of a window too
/// narrow to give it that.
fn search_width(s: &App) -> f32 {
    let body = body_width(s);
    260.0_f32.min(body * 0.45).max(96.0)
}

fn icon_button(p: Paint, which: Ico, dim: bool, tip: &str) -> El {
    let ink = if dim { p.disabled } else { p.secondary };
    el().size(32.0, 32.0)
        .radius(4.0)
        .hover(p.hover)
        .press(p.press)
        .center()
        .child(ico(p, which, 17.0, ink))
        .help(tip)
}

fn text_button(p: Paint, which: Ico, label: &str, chevron: bool, dim: bool) -> El {
    text_button_parts(p, which, Some(label), chevron, dim)
}

/// The same button without its word, for a window too narrow to hold a row of
/// them: the icon keeps the press and the tooltip keeps the name.
fn text_button_bare(p: Paint, which: Ico, chevron: bool, dim: bool) -> El {
    text_button_parts(p, which, None, chevron, dim)
}

fn text_button_parts(p: Paint, which: Ico, label: Option<&str>, chevron: bool, dim: bool) -> El {
    let ink = if dim { p.disabled } else { p.secondary };
    let mut b = row()
        .h(32.0)
        .px(8.0)
        .gap(6.0)
        .radius(4.0)
        .hover(p.hover)
        .press(p.press)
        .items_center()
        .child(ico(p, which, 16.0, ink));
    if let Some(label) = label {
        b = b.child(text(label).font(UI_TEXT).color(if dim { p.disabled } else { p.text }));
    }
    if chevron {
        b = b.child(ico(p, Ico::ChevronDown, 10.0, ink));
    }
    b
}

fn accent_button(p: Paint, which: Ico, label: &str) -> El {
    row()
        .h(32.0)
        .px(8.0)
        .gap(6.0)
        .radius(4.0)
        .hover(p.hover)
        .press(p.press)
        .items_center()
        .child(ico(p, which, 16.0, p.accent))
        .child(text(label).font(UI_TEXT).color(p.text))
}

fn command_bar(s: &App, p: Paint) -> El {
    let has_sel = !s.selected.is_empty();
    // A narrow window keeps the icons and drops the words: seven labelled
    // buttons and a Details toggle do not fit under about 560 points of body,
    // and overflowing them past the edge is what went out of bounds.
    let words = !narrow(s);
    let label_button = |which: Ico, label: &str, chevron: bool| {
        if words {
            text_button(p, which, label, chevron, false)
        } else {
            text_button_bare(p, which, chevron, false).help(label)
        }
    };
    let mut bar = with_chrome_material(
        row()
            .key("command")
            .w_full()
            .h(COMMAND_H)
            .fill(chrome_fill(s, p.command))
            .px(10.0),
        s,
    )
        .gap(2.0)
        .items_center()
        .child(
            label_button(Ico::New, "New", true)
                .key("cmd-new")
                .drawn_rect_into(&s.rect_new)
                .help("New item")
                .on_press(|s: &mut App| {
                    let r = s.rect_new.get();
                    open_drop(s, DropMenu::New, r);
                }),
        )
        .child(el().w(p.hair).h(20.0).fill(p.line).mx(6.0));
    // The file-operation buttons are the first to go when the row will not fit:
    // the context menu and the keyboard still have every one of them.
    if !tight(s) {
        for (which, label) in [
            (Ico::Cut, "Cut"),
            (Ico::Copy, "Copy"),
            (Ico::Paste, "Paste"),
            (Ico::Rename, "Rename"),
            (Ico::Share, "Share"),
            (Ico::Delete, "Delete"),
        ] {
            let dim = !has_sel && !matches!(which, Ico::Paste);
            bar = bar.child(icon_button(p, which, dim, label).on_press(move |s: &mut App| {
                match which {
                    Ico::Cut => cut_selection(s),
                    Ico::Copy => copy_selection(s),
                    Ico::Paste => begin_paste(s),
                    Ico::Rename => begin_rename(s),
                    Ico::Delete => begin_delete(s, false),
                    _ => s.notice = "Sharing arrives with the share sheet".into(),
                }
            }));
        }
    }
    if s.view == View::RecycleBin {
        bar = bar.child(
            label_button(Ico::Delete, "Empty", false)
                .key("cmd-empty-bin")
                .help("Empty the Recycle Bin")
                .on_press(|s: &mut App| {
                    if !s.bin_confirm {
                        s.bin_confirm = true;
                        s.notice = "Press Empty again to delete everything in the bin permanently".into();
                        return;
                    }
                    s.bin_confirm = false;
                    start_bin_purge(s, None);
                }),
        );
    }
    bar = bar
        .child(el().w(p.hair).h(20.0).fill(p.line).mx(6.0))
        .child(
            label_button(Ico::Sort, "Sort", true)
                .key("cmd-sort")
                .drawn_rect_into(&s.rect_sort)
                .help("Sort")
                .on_press(|s: &mut App| {
                    let r = s.rect_sort.get();
                    open_drop(s, DropMenu::Sort, r);
                }),
        )
        .child(
            label_button(Ico::View, "View", true)
                .key("cmd-view")
                .drawn_rect_into(&s.rect_view)
                .help("View")
                .on_press(|s: &mut App| {
                    let r = s.rect_view.get();
                    open_drop(s, DropMenu::View, r);
                }),
        );
    bar = bar.child(
        label_button(Ico::Filter, "Filter", true)
            .key("cmd-filter")
            .drawn_rect_into(&s.rect_filter)
            .help("Filter by type")
            .on_press(|s: &mut App| {
                let r = s.rect_filter.get();
                open_drop(s, DropMenu::Filter, r);
            }),
    );
    if s.contextual {
        bar = bar
            .child(el().w(p.hair).h(20.0).fill(p.line).mx(6.0))
            .child(
                accent_button(p, Ico::SetBackground, "Set as background").on_press(
                    |s: &mut App| {
                        s.notice = "Set as background is not implemented in this slice".into();
                    },
                ),
            )
            .child(
                accent_button(p, Ico::RotateLeft, "Rotate left").on_press(|s: &mut App| {
                    s.notice = "Rotate left is not implemented in this slice".into();
                }),
            )
            .child(
                accent_button(p, Ico::RotateRight, "Rotate right").on_press(|s: &mut App| {
                    s.notice = "Rotate right is not implemented in this slice".into();
                }),
            );
    }
    bar = bar
        .child(el().w(p.hair).h(20.0).fill(p.line).mx(6.0))
        .child(
            icon_button(p, Ico::More, false, "More")
                .key("cmd-more")
                .drawn_rect_into(&s.rect_more)
                .on_press(|s: &mut App| {
                    let r = s.rect_more.get();
                    open_drop(s, DropMenu::More, r);
                }),
        )
        .child(el().grow(1.0));
    let details = label_button(Ico::Details, "Details", false)
        .help("Toggle the details pane")
        .on_press(|s: &mut App| {
            s.preview = !s.preview;
        });
    // Lit only when the pane is actually on screen: a window too narrow for it
    // leaves the button unlit rather than claiming a pane nobody can see.
    bar.child(if preview_shown(s) {
        details.fill(p.rail_sel)
    } else {
        details
    })
}

// ----------------------------------------------------------------- menus ----

/// One row of a flyout or context menu. `leading` is the check/icon column; the
/// caller attaches the press action. Disabled rows draw dimmed and inert.
fn menu_item(p: Paint, label: &str, leading: Option<Ico>, hint: Option<&str>, disabled: bool) -> El {
    let ink = if disabled { p.disabled } else { p.text };
    let mark = match leading {
        Some(w) => ico(p, w, 15.0, if disabled { p.disabled } else { p.secondary }),
        None => el().size(15.0, 15.0),
    };
    let mut r = row()
        .w_full()
        .h(MENU_ROW_H)
        .px(8.0)
        .gap(8.0)
        .radius(4.0)
        .fill(Color::TRANSPARENT)
        .items_center()
        .child(el().w(18.0).center().child(mark))
        .child(text(label).font(UI_TEXT).color(ink).grow(1.0).min_w(0.0).truncate());
    if let Some(h) = hint {
        r = r.child(text(h).font(CAPTION).color(p.tertiary));
    }
    if !disabled {
        // Settling on another row closes an open submenu, after a moment.
        r = r.hover(p.hover).press(p.press).on_hover(leave_openwith_row);
    }
    r
}

/// One app of the "Open with" submenu: its own icon (Lyre's app mark when it
/// has none), its name, and "Default" beside the one the system uses today.
fn menu_app_item(p: Paint, label: &str, icon: Option<&Pixels>, is_default: bool) -> El {
    let mark = match icon {
        Some(pixels) => el().size(16.0, 16.0).pixels(pixels),
        None => ico(p, Ico::App, 15.0, p.secondary),
    };
    let mut r = row()
        .w_full()
        .h(MENU_ROW_H)
        .px(8.0)
        .gap(8.0)
        .radius(4.0)
        .fill(Color::TRANSPARENT)
        .items_center()
        .child(el().w(18.0).center().child(mark))
        .child(text(label).font(UI_TEXT).color(p.text).grow(1.0).min_w(0.0).truncate());
    if is_default {
        r = r.child(text("Default").font(CAPTION).color(p.tertiary));
    }
    r.hover(p.hover).press(p.press)
}

fn menu_sep(p: Paint) -> El {
    el().w_full().h(p.hair).fill(p.menu_line).my(4.0)
}

fn menu_heading(p: Paint, label: &str) -> El {
    row()
        .w_full()
        .h(24.0)
        .px(12.0)
        .items_center()
        .child(text(label).font(CAPTION).color(p.tertiary))
}

/// Old customize choices in today's terms. Registry verbs were remembered as
/// `verb|<origin>|<name>`, and `<name>` is the canonical verb Windows' menu
/// reports for the same item. Items an extension drew had ids no menu read
/// can match, so those are dropped and turned on again from the new list.
fn migrate_menu_shown(ids: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for id in ids {
        let id = if let Some(rest) = id.strip_prefix("verb|") {
            match rest.split_once('|') {
                Some((_, name)) if !name.contains('/') => format!("shell|v:{}", name.to_lowercase()),
                _ => continue,
            }
        } else if id.starts_with("handler|") {
            continue;
        } else {
            id
        };
        if !out.contains(&id) {
            out.push(id);
        }
    }
    out
}

/// Whether the person turned on any item from Windows' menu. Until they do, a
/// right-click never asks Windows for it.
fn any_shell_item_on(s: &App) -> bool {
    s.menu_shown.iter().any(|id| id.starts_with("shell|"))
}

/// What the customize dialog lists Windows' items for: the item it was opened
/// on, else the current folder as an item, or that folder's empty area.
fn customize_target(s: &App) -> shellmenu::Target {
    let root = s.root.to_string_lossy().into_owned();
    match s.customize_tab {
        MenuScope::Items => shellmenu::Target {
            paths: vec![s.customize_item.as_deref().map_or(root, |item| cloudui::stand_in(s, item))],
            background: false,
        },
        MenuScope::Background => shellmenu::Target {
            paths: vec![root],
            background: true,
        },
    }
}

/// What Windows is asked for its menu for the items at `target`: their paths,
/// or for one drive file a local file standing in for it. A drive folder, or
/// several drive items, have none.
fn item_shell_target(s: &App, target: usize) -> Option<shellmenu::Target> {
    let paths = context_paths(s, target);
    let paths = match paths.as_slice() {
        [one] if cloud::is_cloud(one) => {
            if context_is_dir(s, target) {
                return None;
            }
            vec![cloudui::stand_in(s, one)]
        }
        _ if paths.iter().any(|p| cloud::is_cloud(p)) => return None,
        _ => paths,
    };
    (!paths.is_empty()).then_some(shellmenu::Target { paths, background: false })
}

/// Whether the item at `target` is a folder.
fn context_is_dir(s: &App, target: usize) -> bool {
    let entry = if s.searching { s.search_hits.get(target).map(|h| &h.entry) } else { s.entries.get(target) };
    entry.is_some_and(|e| e.is_dir)
}

/// The target of the open right-click menu, when it is one Windows has a menu
/// for and the person wants items from it.
fn context_shell_target(s: &App) -> Option<shellmenu::Target> {
    if !any_shell_item_on(s) {
        return None;
    }
    match &s.menu {
        Some(Menu::Context { scope: CtxScope::Item, target, .. }) => {
            item_shell_target(s, *target)
        }
        Some(Menu::Context { scope: CtxScope::Background, .. }) if s.view == View::Files => {
            Some(shellmenu::Target {
                paths: vec![s.root.to_string_lossy().into_owned()],
                background: true,
            })
        }
        _ => None,
    }
}

/// How long a right-click waits for the items from Windows' menu before it
/// shows without them. Opening complete beats opening early and growing.
const SHELL_HOLD: std::time::Duration = std::time::Duration::from_millis(400);
/// How long a read stays good for another right-click on the same items.
const SHELL_FRESH: std::time::Duration = std::time::Duration::from_secs(10);

/// The ids from Windows' menu that are turned on.
fn shell_ids_on(s: &App) -> Vec<String> {
    s.menu_shown.iter().filter(|id| id.starts_with("shell|")).cloned().collect()
}

/// Whether a read made for `had` also holds everything `want` asks for.
fn read_covers(had: &shellmenu::Wanted, want: &shellmenu::Wanted) -> bool {
    match (had, want) {
        (None, _) => true,
        (Some(_), None) => false,
        (Some(had), Some(want)) => want.iter().all(|id| had.contains(id)),
    }
}

/// Ask Windows for its menu when the open menu or the customize dialog needs
/// more than the last read holds. Runs in `poll`; the answer comes back through
/// `drain_shell_menu`. The customize dialog reads everything; a right-click
/// reads only what the turned-on items need, and holds the menu back briefly
/// so it opens with them.
fn sync_shell_menu(s: &mut App) {
    if !s.shell_menu {
        s.shell_hold = None;
        return;
    }
    if !s.shell_warmed && any_shell_item_on(s) {
        s.shell_warmed = true;
        shellmenu::warm();
    }
    let (target, wanted) = if s.customize_open {
        (customize_target(s), None)
    } else {
        match context_shell_target(s) {
            Some(target) => (target, Some(shell_ids_on(s))),
            None => {
                s.shell_hold = None;
                return;
            }
        }
    };
    let fresh = s.customize_open || s.shell_built_at.is_some_and(|at| at.elapsed() < SHELL_FRESH);
    if fresh
        && s.shell_built.as_ref().is_some_and(|built| built.target == target)
        && read_covers(&s.shell_built_wanted, &wanted)
    {
        return;
    }
    if s
        .shell_pending
        .as_ref()
        .is_some_and(|(pending, had)| *pending == target && read_covers(had, &wanted))
    {
        return;
    }
    if !s.customize_open {
        s.shell_hold = Some(Instant::now() + SHELL_HOLD);
    }
    s.shell_pending = Some((target.clone(), wanted.clone()));
    s.shell_error = None;
    let tx = s.shell_tx.clone();
    let waker = s.waker.clone();
    let asked = (target.clone(), wanted.clone());
    shellmenu::build(target, wanted, move |answer| {
        if tx.send(ShellMsg::Built(asked.0, asked.1, answer)).is_ok()
            && let Some(wake) = waker
        {
            wake();
        }
    });
}

/// Whether the open right-click menu is still held back for Windows' items.
fn shell_held(s: &App) -> bool {
    s.shell_pending.is_some() && s.shell_hold.is_some_and(|until| Instant::now() < until)
}

/// Whether a right-click menu held back for Windows' items shows this frame.
fn menu_released(s: &App, was_held: bool) -> bool {
    was_held && matches!(s.menu, Some(Menu::Context { .. })) && !shell_held(s)
}

/// Where a menu at `(x, y)` grows from, in units of its own size: the corner
/// nearest the point it was opened at `(ax, ay)`. A menu pushed up or left to
/// stay in the window grows from its bottom or right edge.
fn menu_origin(x: f32, y: f32, ax: f32, ay: f32) -> (f32, f32) {
    let ox = if x + 0.5 < ax { 1.0 } else { 0.0 };
    let oy = if y + 0.5 < ay { 1.0 } else { 0.0 };
    (ox, oy)
}

/// Take the shell thread's answers; true to redraw.
fn drain_shell_menu(s: &mut App) -> bool {
    let mut changed = false;
    while let Ok(msg) = s.shell_rx.try_recv() {
        match msg {
            ShellMsg::Built(target, wanted, answer) => {
                // An answer for a menu the person has moved on from is dropped.
                if s.shell_pending.as_ref() != Some(&(target, wanted.clone())) {
                    continue;
                }
                s.shell_pending = None;
                s.shell_hold = None;
                match answer {
                    Ok(built) => {
                        s.shell_built = Some(built);
                        s.shell_built_wanted = wanted;
                        s.shell_built_at = Some(Instant::now());
                        if let Some((path, id)) = s.shell_run_after.take() {
                            let item = s.shell_built.as_ref().filter(|b| b.target.paths == [path.clone()]).and_then(|b| {
                                b.items.iter().flat_map(shellmenu::Item::flatten).find(|i| i.id == id).cloned()
                            });
                            match item {
                                Some(item) => run_shell_item(s, &item),
                                None => s.notice = "That command is not offered for this file any more".into(),
                            }
                        }
                    }
                    Err(err) => {
                        s.shell_built = None;
                        if s.shell_run_after.take().is_some() {
                            s.notice = err.clone();
                        }
                        s.shell_error = Some(err);
                    }
                }
                changed = true;
            }
            ShellMsg::Ran(Err(err)) => {
                s.notice = err;
                changed = true;
            }
            ShellMsg::Ran(Ok(())) => {}
        }
    }
    changed
}

/// Run the item `id` of Windows' menu for the file at `path`: the menu is
/// read for it first, and the item runs when it lands (`drain_shell_menu`).
pub(crate) fn run_shell_item_on(s: &mut App, path: &str, id: &str) {
    let target = shellmenu::Target { paths: vec![path.to_string()], background: false };
    let wanted = Some(vec![id.to_string()]);
    s.shell_pending = Some((target.clone(), wanted.clone()));
    s.shell_run_after = Some((path.to_string(), id.to_string()));
    let tx = s.shell_tx.clone();
    let waker = s.waker.clone();
    let asked = (target.clone(), wanted.clone());
    shellmenu::build(target, wanted, move |answer| {
        if tx.send(ShellMsg::Built(asked.0, asked.1, answer)).is_ok()
            && let Some(wake) = waker
        {
            wake();
        }
    });
}

/// Run one item of Windows' menu on the shell thread.
fn run_shell_item(s: &mut App, item: &shellmenu::Item) {
    let Some(built) = s.shell_built.as_ref() else {
        return;
    };
    let tx = s.shell_tx.clone();
    let waker = s.waker.clone();
    shellmenu::invoke(built.target.clone(), built.session, item.clone(), move |answer| {
        if tx.send(ShellMsg::Ran(answer)).is_ok()
            && let Some(wake) = waker
        {
            wake();
        }
    });
    s.menu = None;
}

/// The items from Windows' menu the person has turned on, as rows under a
/// separator. Empty while the menu is still being read, or when none is on.
fn shell_menu_rows(s: &App, p: Paint, target: &shellmenu::Target, cloud_file: Option<&str>) -> (Vec<El>, f32) {
    let mut rows = Vec::new();
    let mut h = 0.0;
    if let Some(built) = s.shell_built.as_ref().filter(|built| built.target == *target) {
        push_shell_rows(s, p, &built.items, cloud_file, &mut rows, &mut h);
    }
    if rows.is_empty() {
        return (rows, h);
    }
    let mut all = Vec::with_capacity(rows.len() + 1);
    all.push(menu_sep(p));
    all.extend(rows);
    (all, h + 9.0)
}

/// The paths a context action applies to: the whole selection when the clicked
/// item is part of it, otherwise just that item. Explorer behaves this way, and
/// an extension needs all of them, not the one the pointer happened to be over.
fn context_paths(s: &App, target: usize) -> Vec<String> {
    let pick = |index: usize| -> Option<String> {
        if s.searching {
            s.search_hits.get(index).map(|hit| hit.entry.path.clone())
        } else {
            s.entries.get(index).map(|entry| entry.path.clone())
        }
    };
    if s.selected.len() > 1 && s.selected.contains(&target) {
        let picked: Vec<String> = s.selected.iter().filter_map(|index| pick(*index)).collect();
        if !picked.is_empty() {
            return picked;
        }
    }
    pick(target).into_iter().collect()
}

/// Append Windows' menu items that are on, a submenu as a heading over the
/// items under it.
fn push_shell_rows(
    s: &App,
    p: Paint,
    items: &[shellmenu::Item],
    cloud_file: Option<&str>,
    rows: &mut Vec<El>,
    h: &mut f32,
) {
    for item in items {
        // For a drive file Windows works on its kept copy, so what would act
        // on the copy as a file of this computer (delete it, rename it, show
        // where it is) is left out; what works on its contents stays.
        if cloud_file.is_some() && !shellmenu::fits_a_copy(&item.id) {
            continue;
        }
        if item.children.is_empty() {
            if !item_shown(s, &item.id, false) {
                continue;
            }
            let mut row = menu_item(p, &item.label, None, None, !item.enabled);
            if item.enabled {
                let picked = item.clone();
                row = match cloud_file {
                    Some(file) => {
                        let (file, id) = (file.to_string(), item.id.clone());
                        row.on_press(move |s: &mut App| cloudui::open_file_then(s, &file, cloudui::Then::Shell(id.clone())))
                    }
                    None => row.on_press(move |s: &mut App| run_shell_item(s, &picked)),
                };
            }
            rows.push(row);
            *h += MENU_ROW_H;
        } else {
            // A submenu is only worth drawing when something under it is on.
            if !item
                .flatten()
                .iter()
                .any(|child| child.children.is_empty() && item_shown(s, &child.id, false))
            {
                continue;
            }
            rows.push(menu_heading(p, &item.label));
            *h += 24.0;
            push_shell_rows(s, p, &item.children, cloud_file, rows, h);
        }
    }
}

/// Anchor a flyout just below its trigger, from the trigger's drawn rect.
/// Pressing the same trigger again closes it, as a menu button should.
fn open_drop(s: &mut App, kind: DropMenu, r: [f32; 4]) {
    if matches!(&s.menu, Some(Menu::Drop { kind: open, .. }) if *open == kind) {
        s.menu = None;
        return;
    }
    s.menu = Some(Menu::Drop { kind, x: r[0], y: r[1] + r[3] + 2.0 });
}

/// The open menu as a window-level overlay: a full-window scrim that closes it
/// on any outside press, and the panel itself, clamped to the window edges.
fn menu_overlay(s: &App, p: Paint) -> El {
    s.openwith_anchor.set(None);
    let Some(menu) = s.menu.clone() else {
        return el().key("menu-none");
    };
    if matches!(menu, Menu::Context { .. }) && shell_held(s) {
        return el().key("menu-none");
    }
    let win = s.rect_window.get();
    let (ww, wh) = (win[2], win[3]);
    let mut rows: Vec<El> = Vec::new();
    let mut h = 8.0;
    // The "Open with" row's top inside the rows, when the menu has one.
    let mut openwith_row: Option<f32> = None;
    let (ax, ay) = match &menu {
        Menu::Drop { x, y, .. } | Menu::Context { x, y, .. } => (*x, *y),
    };

    match &menu {
        Menu::Drop { kind, .. } => {
            match kind {
                DropMenu::New => {
                    rows.push(
                        menu_item(p, "Folder", Some(Ico::New), None, false)
                            .on_press(|s: &mut App| begin_new_folder(s)),
                    );
                    rows.push(
                        menu_item(p, "File", Some(Ico::New), None, false)
                            .on_press(|s: &mut App| begin_new_file(s)),
                    );
                    rows.push(menu_item(p, "Shortcut", Some(Ico::New), None, true));
                    h += MENU_ROW_H * 3.0;
                }
                DropMenu::Subfolders => {
                    if s.tail_folders.is_empty() {
                        rows.push(menu_item(p, "No subfolders", None, None, true));
                        h += MENU_ROW_H;
                    }
                    for (name, path) in s.tail_folders.clone() {
                        rows.push(
                            menu_item(p, &name, None, None, false).on_press(
                                move |s: &mut App| {
                                    s.menu = None;
                                    go(s, PathBuf::from(&path));
                                },
                            ),
                        );
                        h += MENU_ROW_H;
                    }
                }
                DropMenu::PickType => {
                    let filters = picker::request().map(|request| request.filters.clone()).unwrap_or_default();
                    let showing = s.pick.as_ref().map(|pick| pick.filter);
                    for (index, filter) in filters.into_iter().enumerate() {
                        let label = if filter.name.trim().is_empty() { filter.spec.clone() } else { format!("{} ({})", filter.name, filter.spec) };
                        let leading = (showing == Some(index)).then_some(Ico::Check);
                        rows.push(menu_item(p, &label, leading, None, false).on_press(move |s: &mut App| {
                            if let Some(pick) = s.pick.as_mut() {
                                pick.filter = index;
                                pick.confirm = None;
                            }
                            s.marquee_rects.borrow_mut().clear();
                            refresh_visible(s);
                            s.menu = None;
                        }));
                        h += MENU_ROW_H;
                    }
                }
                DropMenu::Sort => {
                    for (k, label) in [(0u8, "Name"), (1, "Date modified"), (2, "Type"), (3, "Size")] {
                        let leading = (s.sort == k).then_some(Ico::Check);
                        rows.push(
                            menu_item(p, label, leading, None, false).on_press(move |s: &mut App| {
                                s.sort = k;
                                s.keep_order = false;
                                s.marquee_rects.borrow_mut().clear();
                                refresh_visible(s);
                                s.menu = None;
                            }),
                        );
                        h += MENU_ROW_H;
                    }
                    rows.push(menu_sep(p));
                    h += 9.0;
                    for (desc, label) in [(false, "Ascending"), (true, "Descending")] {
                        let leading = (s.sort_desc == desc).then_some(Ico::Check);
                        rows.push(
                            menu_item(p, label, leading, None, false).on_press(move |s: &mut App| {
                                s.sort_desc = desc;
                                s.keep_order = false;
                                s.marquee_rects.borrow_mut().clear();
                                refresh_visible(s);
                                s.menu = None;
                            }),
                        );
                        h += MENU_ROW_H;
                    }
                    rows.push(menu_sep(p));
                    h += 9.0;
                    let g = s.group_by_date;
                    rows.push(
                        menu_item(p, "Group by date", g.then_some(Ico::Check), None, false).on_press(
                            move |s: &mut App| {
                                s.group_by_date = !g;
                                s.marquee_rects.borrow_mut().clear();
                                refresh_visible(s);
                                s.menu = None;
                            },
                        ),
                    );
                    h += MENU_ROW_H;
                }
                DropMenu::View => {
                    for (m, label, icon) in [
                        (Mode::Details, "Details", Ico::Details),
                        (Mode::List, "List", Ico::List),
                        (Mode::Tiles, "Tiles", Ico::Tiles),
                        (Mode::Grid, "Large icons", Ico::Grid),
                    ] {
                        let leading = if s.mode == m { Some(Ico::Check) } else { Some(icon) };
                        rows.push(
                            menu_item(p, label, leading, None, false)
                                .on_press(move |s: &mut App| {
                                    s.mode = m;
                                    s.marquee_rects.borrow_mut().clear();
                                    s.menu = None;
                                }),
                        );
                        h += MENU_ROW_H;
                    }
                    rows.push(menu_sep(p));
                    h += 9.0;
                    let c = s.compact;
                    rows.push(
                        menu_item(p, "Compact view", c.then_some(Ico::Check), None, false).on_press(
                            move |s: &mut App| {
                                s.compact = !c;
                                s.marquee_rects.borrow_mut().clear();
                                s.menu = None;
                            },
                        ),
                    );
                    h += MENU_ROW_H;
                    rows.push(menu_sep(p));
                    h += 9.0;
                    let sh = s.show_hidden;
                    rows.push(
                        menu_item(p, "Show hidden items", sh.then_some(Ico::Check), None, false)
                            .on_press(move |s: &mut App| {
                                s.show_hidden = !sh;
                                s.marquee_rects.borrow_mut().clear();
                                refresh_visible(s);
                                s.menu = None;
                            }),
                    );
                    h += MENU_ROW_H;
                    let se = s.show_extensions;
                    rows.push(
                        menu_item(p, "File name extensions", se.then_some(Ico::Check), None, false)
                            .on_press(move |s: &mut App| {
                                s.show_extensions = !se;
                                s.menu = None;
                            }),
                    );
                    h += MENU_ROW_H;
                    if cfg!(target_os = "windows") {
                        let sp = s.show_protected;
                        rows.push(
                            menu_item(p, "Show protected OS files", sp.then_some(Ico::Check), None, false)
                                .on_press(move |s: &mut App| {
                                    s.show_protected = !sp;
                                    s.marquee_rects.borrow_mut().clear();
                                    refresh_visible(s);
                                    s.menu = None;
                                }),
                        );
                        h += MENU_ROW_H;
                    }
                    let pr = s.preview;
                    rows.push(
                        menu_item(p, "Preview pane", pr.then_some(Ico::Check), None, false).on_press(
                            move |s: &mut App| {
                                s.preview = !pr;
                                s.menu = None;
                            },
                        ),
                    );
                    h += MENU_ROW_H;
                    let nv = s.nav_open;
                    rows.push(
                        menu_item(p, "Navigation pane", nv.then_some(Ico::Check), None, false)
                            .on_press(move |s: &mut App| {
                                s.nav_open = !nv;
                                s.menu = None;
                            }),
                    );
                    h += MENU_ROW_H;
                }
                DropMenu::Filter => {
                    for f in [
                        Filter::All,
                        Filter::Folders,
                        Filter::Documents,
                        Filter::Images,
                        Filter::Video,
                        Filter::Audio,
                        Filter::Archives,
                        Filter::Code,
                    ] {
                        let leading = (s.filter == f).then_some(Ico::Check);
                        rows.push(
                            menu_item(p, f.label(), leading, None, false).on_press(move |s: &mut App| {
                                s.filter = f;
                                s.marquee_rects.borrow_mut().clear();
                                refresh_visible(s);
                                s.menu = None;
                            }),
                        );
                        h += MENU_ROW_H;
                    }
                }
                DropMenu::More => {
                    // Undo and redo first, dimmed when there is nothing to take
                    // back or do again, so the shortcut is discoverable.
                    rows.push(
                        menu_item(p, "Undo", None, Some("Ctrl+Z"), s.undo.is_empty())
                            .on_press(|s: &mut App| {
                                s.menu = None;
                                undo_last(s);
                            }),
                    );
                    h += MENU_ROW_H;
                    rows.push(
                        menu_item(p, "Redo", None, Some("Ctrl+Y"), s.redo.is_empty())
                            .on_press(|s: &mut App| {
                                s.menu = None;
                                redo_last(s);
                            }),
                    );
                    h += MENU_ROW_H;
                    rows.push(menu_sep(p));
                    h += 9.0;
                    rows.push(
                        menu_item(p, "Refresh", Some(Ico::Refresh), Some("F5"), false).on_press(
                            |s: &mut App| {
                                refresh_folder(s);
                                s.menu = None;
                            },
                        ),
                    );
                    h += MENU_ROW_H;
                    rows.push(
                        menu_item(p, "Select all", None, Some("Ctrl+A"), false).on_press(
                            |s: &mut App| {
                                select_all(s);
                                s.menu = None;
                            },
                        ),
                    );
                    h += MENU_ROW_H;
                    let path = s
                        .selected
                        .first()
                        .and_then(|&i| {
                            if s.searching {
                                s.search_hits.get(i).map(|h| h.entry.path.clone())
                            } else {
                                s.entries.get(i).map(|e| e.path.clone())
                            }
                        })
                        .unwrap_or_default();
                    let has_sel = !path.is_empty();
                    let copy = path.clone();
                    rows.push(
                        menu_item(p, "Copy path", None, None, !has_sel).on_press_tx(
                            move |s: &mut App, tx: &mut Tx| {
                                if !copy.is_empty() {
                                    tx.copy(copy.clone());
                                    s.notice = "Path copied to clipboard".into();
                                }
                                s.menu = None;
                            },
                        ),
                    );
                    h += MENU_ROW_H;
                    rows.push(
                        menu_item(p, "Restore sidebar folders", Some(Ico::Pin), None, s.hidden_places.is_empty())
                            .on_press(|s: &mut App| {
                                s.hidden_places.clear();
                                s.menu = None;
                            }),
                    );
                    h += MENU_ROW_H;
                    rows.push(menu_sep(p));
                    h += 9.0;
                    let ms = defaultmanager::state();
                    if ms.unsupported.is_some() {
                        rows.push(menu_item(p, "Open folders with Lyre", Some(Ico::ThisPc), None, true));
                        h += MENU_ROW_H;
                    } else if ms.is_default {
                        rows.push(
                            menu_item(p, "Stop opening folders with Lyre", Some(Ico::ThisPc), None, false)
                                .on_press(|s: &mut App| {
                                    match defaultmanager::restore() {
                                        Ok(_) => s.notice = "Folders open with the previous file manager again".into(),
                                        Err(e) => s.notice = e,
                                    }
                                    s.menu = None;
                                }),
                        );
                        h += MENU_ROW_H;
                        if cfg!(windows) {
                            rows.push(
                                menu_item(p, "Take Win+E even with Lyre closed", winkey::agent_enabled().then_some(Ico::Check), None, false)
                                    .on_press(|s: &mut App| {
                                        match winkey::set_agent(!winkey::agent_enabled()) {
                                            Ok(true) => s.notice = "Win+E opens Lyre even with every window closed".into(),
                                            Ok(false) => s.notice = "Win+E opens Lyre only while a Lyre window is open".into(),
                                            Err(e) => s.notice = e,
                                        }
                                    }),
                            );
                            h += MENU_ROW_H;
                        }
                    } else {
                        rows.push(
                            menu_item(p, "Open folders with Lyre…", Some(Ico::ThisPc), None, false)
                                .on_press(|s: &mut App| {
                                    open_dialog(s, Dialog::DefaultManager);
                                    s.menu = None;
                                }),
                        );
                        h += MENU_ROW_H;
                    }
                    if ms.unsupported.is_none() {
                        rows.push(
                            menu_item(p, "Ask to be default at startup", s.prompt_default_manager.then_some(Ico::Check), None, false)
                                .on_press(|s: &mut App| {
                                    s.prompt_default_manager = !s.prompt_default_manager;
                                }),
                        );
                        h += MENU_ROW_H;
                    }
                    rows.push(
                        menu_item(p, "Check for updates", Some(Ico::Refresh), None, s.update_busy)
                            .on_press(|s: &mut App| {
                                start_update_check(s, false);
                                s.menu = None;
                            }),
                    );
                    h += MENU_ROW_H;
                    rows.push(
                        menu_item(p, "Check for updates at startup", s.update_check_startup.then_some(Ico::Check), None, false)
                            .on_press(|s: &mut App| {
                                s.update_check_startup = !s.update_check_startup;
                            }),
                    );
                    h += MENU_ROW_H;
                    rows.push(menu_sep(p));
                    h += 9.0;
                    rows.push(menu_heading(p, "Appearance"));
                    h += 24.0;
                    let theme = s.theme;
                    for (choice, label) in [
                        (theme::Theme::System, "Follow system"),
                        (theme::Theme::Light, "Light"),
                        (theme::Theme::Dark, "Dark"),
                        (theme::Theme::Custom, "Custom…"),
                    ] {
                        rows.push(
                            menu_item(
                                p,
                                label,
                                (theme == choice).then_some(Ico::Check),
                                None,
                                false,
                            )
                            .on_press(move |s: &mut App| {
                                if choice == theme::Theme::Custom {
                                    open_custom_panel(s);
                                } else {
                                    set_theme(s, choice);
                                }
                                s.menu = None;
                            }),
                        );
                        h += MENU_ROW_H;
                    }
                }
            }
        }
        Menu::Context { scope, target, .. } => {
            let target = *target;
            match scope {
                CtxScope::Item => {
                    if s.view == View::RecycleBin
                        && let Some(item) = s.bin_items.get(target).cloned()
                    {
                        let restore_item = item.clone();
                            rows.push(
                                menu_item(p, "Restore", Some(Ico::Restore), None, false).on_press(
                                    move |s: &mut App| {
                                        match fileops::bin_restore(&restore_item) {
                                            Ok(()) => s.notice = "Restored from the Recycle Bin".into(),
                                            Err(e) => s.notice = e,
                                        }
                                        s.bin_cache = None;
                                        spawn_bin_scan(s);
                                        s.menu = None;
                                    },
                                ),
                            );
                            h += MENU_ROW_H;
                            let victim = item;
                            rows.push(
                                menu_item(p, "Delete permanently", Some(Ico::Delete), None, false)
                                    .on_press(move |s: &mut App| {
                                        s.menu = None;
                                        open_dialog(s, Dialog::BinDelete { item: victim.clone() });
                                    }),
                            );
                        h += MENU_ROW_H;
                    }
                    let entry = if s.searching {
                        s.search_hits.get(target).map(|h| &h.entry)
                    } else {
                        s.entries.get(target)
                    };
                    let is_dir = entry.map(|e| e.is_dir).unwrap_or(false);
                    let path = entry.map(|e| e.path.clone()).unwrap_or_default();
                    // A drive item has no file here for other apps, the shell or
                    // the Properties reader to look at.
                    let remote = cloud::is_cloud(&path);
                    if menu_visible(s, "open") {
                        let open = path.clone();
                        let open_label = if is_dir { "Open" } else { "Open with default app" };
                        rows.push(
                            menu_item(p, open_label, Some(Ico::Open), Some("Enter"), false).on_press(move |s: &mut App| {
                                open_path(s, &open, is_dir);
                                s.menu = None;
                            }),
                        );
                        h += MENU_ROW_H;
                    }
                    if is_dir {
                        if menu_visible(s, "open-tab") {
                            rows.push(menu_item(p, "Open in new tab", None, None, true));
                            h += MENU_ROW_H;
                        }
                    } else if menu_visible(s, "open-with") {
                        // A cascade, as Explorer's: hovering the row lists the
                        // apps beside the menu (see `openwith_overlay`).
                        let menu_at = (ax, ay);
                        let (hover_path, press_path) = (path.clone(), path.clone());
                        let mut row = menu_item(p, "Open with", Some(Ico::App), None, false)
                            .child(ico(p, Ico::ChevronRight, 12.0, p.secondary))
                            .on_hover(move |s: &mut App| open_openwith_sub(s, menu_at, &hover_path))
                            .on_press(move |s: &mut App| open_openwith_sub(s, menu_at, &press_path));
                        if s.openwith_sub == Some(menu_at) {
                            row = row.fill(p.hover);
                        }
                        rows.push(row);
                        openwith_row = Some(h - 8.0);
                        h += MENU_ROW_H;
                    }
                    if s.searching
                        && menu_visible(s, "open-location")
                        && let Some(parent) = Path::new(&path).parent()
                    {
                        let folder = parent.to_path_buf();
                        let target_path = path.clone();
                        rows.push(
                            menu_item(p, "Open file location", None, None, false).on_press(
                                move |s: &mut App| {
                                    s.menu = None;
                                    open_file_location(s, &folder, &target_path);
                                },
                            ),
                        );
                        h += MENU_ROW_H;
                    }
                    if cloudui::can_sync(s, &path) {
                        rows.push(menu_sep(p));
                        h += 9.0;
                        cloudui::sync_menu(s, p, &path, &mut rows, &mut h);
                    }
                    rows.push(menu_sep(p));
                    h += 9.0;
                    let fav = is_favorite(s, &path);
                    let pin = is_pinned(s, &path);
                    if menu_visible(s, "favorite") {
                        let fp = path.clone();
                        rows.push(
                            menu_item(p, if fav { "Remove from favorites" } else { "Add to favorites" }, Some(Ico::Star), None, false)
                                .on_press(move |s: &mut App| {
                                    toggle_favorite(s, &fp);
                                    s.menu = None;
                                }),
                        );
                        h += MENU_ROW_H;
                    }
                    if menu_visible(s, "pin") {
                        let pp = path.clone();
                        rows.push(
                            menu_item(p, if pin { "Remove from sidebar" } else { "Pin to sidebar" }, Some(Ico::Pin), None, false)
                                .on_press(move |s: &mut App| {
                                    toggle_pin(s, &pp);
                                    s.menu = None;
                                }),
                        );
                        h += MENU_ROW_H;
                    }
                    if menu_visible(s, "copy-path") {
                        let copy = path.clone();
                        rows.push(
                            menu_item(p, "Copy path", None, None, false).on_press_tx(move |s: &mut App, tx: &mut Tx| {
                                tx.copy(copy.clone());
                                s.notice = "Path copied to clipboard".into();
                                s.menu = None;
                            }),
                        );
                        h += MENU_ROW_H;
                    }
                    if !remote && !is_dir && wallpaper::can_set(&path) && menu_visible(s, "wallpaper") {
                        let picture = path.clone();
                        rows.push(
                            menu_item(p, "Set as wallpaper", Some(Ico::SetBackground), None, false).on_press(
                                move |s: &mut App| {
                                    s.menu = None;
                                    s.notice = match wallpaper::set(Path::new(&picture)) {
                                        Ok(()) => "Wallpaper set".into(),
                                        Err(e) => e,
                                    };
                                },
                            ),
                        );
                        h += MENU_ROW_H;
                    }
                    let actionable = entries_actionable(s);
                    for (id, label, icon) in [
                        ("rename", "Rename", Ico::Rename),
                        ("cut", "Cut", Ico::Cut),
                        ("copy", "Copy", Ico::Copy),
                        ("delete", "Delete", Ico::Delete),
                    ] {
                        if menu_visible(s, id) {
                            rows.push(
                                menu_item(p, label, Some(icon), None, !actionable).on_press(move |s: &mut App| {
                                    match id {
                                        "rename" => begin_rename(s),
                                        "cut" => {
                                            cut_selection(s);
                                            s.menu = None;
                                        }
                                        "copy" => {
                                            copy_selection(s);
                                            s.menu = None;
                                        }
                                        "delete" => begin_delete(s, false),
                                        _ => {}
                                    }
                                }),
                            );
                            h += MENU_ROW_H;
                        }
                    }
                    if let Some(shell_target) = item_shell_target(s, target) {
                        let cloud_file = remote.then(|| path.clone());
                        let (shell_rows, shell_h) = shell_menu_rows(s, p, &shell_target, cloud_file.as_deref());
                        rows.extend(shell_rows);
                        h += shell_h;
                    }
                    rows.push(menu_sep(p));
                    h += 9.0;
                    if !remote && menu_visible(s, "properties") {
                        rows.push(
                            menu_item(p, "Properties", Some(Ico::Info), None, false).on_press(move |s: &mut App| {
                                let entry = if s.searching {
                                    s.search_hits.get(target).map(|h| &h.entry)
                                } else {
                                    s.entries.get(target)
                                };
                                if let Some(entry) = entry {
                                    let details = metadata::describe(
                                        Path::new(&entry.path),
                                        entry.is_dir,
                                        kind_label(entry.kind),
                                    );
                                    open_dialog(s, Dialog::Properties(Box::new(details)));
                                }
                                s.menu = None;
                            }),
                        );
                        h += MENU_ROW_H;
                    }
                    let ctx_path = path.clone();
                    rows.push(
                        menu_item(p, "Customize context menu…", Some(Ico::More), None, false).on_press(move |s: &mut App| {
                            open_customize(s, Some(ctx_path.clone()), MenuScope::Items);
                        }),
                    );
                    h += MENU_ROW_H;
                }
                CtxScope::Background => {
                    if s.view == View::RecycleBin {
                        rows.push(
                            menu_item(p, "Empty Recycle Bin", Some(Ico::Delete), None, s.bin_items.is_empty())
                                .on_press(|s: &mut App| {
                                    s.menu = None;
                                    open_dialog(s, Dialog::BinEmpty);
                                }),
                        );
                        h += MENU_ROW_H;
                    }
                    if menu_visible(s, "new-folder") {
                        rows.push(
                            menu_item(p, "New folder", Some(Ico::New), None, false)
                                .on_press(|s: &mut App| begin_new_folder(s)),
                        );
                        h += MENU_ROW_H;
                    }
                    if menu_visible(s, "new-file") {
                        rows.push(
                            menu_item(p, "New file", Some(Ico::New), None, false)
                                .on_press(|s: &mut App| begin_new_file(s)),
                        );
                        h += MENU_ROW_H;
                    }
                    if menu_visible(s, "paste") {
                        rows.push(
                            menu_item(p, "Paste", Some(Ico::Paste), None, s.clipboard.is_none())
                                .on_press(|s: &mut App| begin_paste(s)),
                        );
                        h += MENU_ROW_H;
                    }
                    if menu_visible(s, "sort") {
                        rows.push(menu_sep(p));
                        h += 9.0;
                        rows.push(menu_heading(p, "Sort by"));
                        h += 24.0;
                        for (k, label) in [(0u8, "Name"), (1, "Date modified"), (2, "Type"), (3, "Size")] {
                            let leading = (s.sort == k).then_some(Ico::Check);
                            rows.push(
                                menu_item(p, label, leading, None, false).on_press(move |s: &mut App| {
                                    s.sort = k;
                                    s.keep_order = false;
                                    s.marquee_rects.borrow_mut().clear();
                                    refresh_visible(s);
                                    s.menu = None;
                                }),
                            );
                            h += MENU_ROW_H;
                        }
                    }
                    if menu_visible(s, "view") {
                        rows.push(menu_sep(p));
                        h += 9.0;
                        rows.push(menu_heading(p, "View"));
                        h += 24.0;
                        for (m, label) in [(Mode::Details, "Details"), (Mode::Grid, "Large icons")] {
                            let leading = (s.mode == m).then_some(Ico::Check);
                            rows.push(
                                menu_item(p, label, leading, None, false).on_press(move |s: &mut App| {
                                    s.mode = m;
                                    s.marquee_rects.borrow_mut().clear();
                                    s.menu = None;
                                }),
                            );
                            h += MENU_ROW_H;
                        }
                    }
                    rows.push(menu_sep(p));
                    h += 9.0;
                    if menu_visible(s, "refresh") {
                        rows.push(
                            menu_item(p, "Refresh", Some(Ico::Refresh), Some("F5"), false).on_press(|s: &mut App| {
                                refresh_folder(s);
                                s.menu = None;
                            }),
                        );
                        h += MENU_ROW_H;
                    }
                    if menu_visible(s, "select-all") {
                        rows.push(
                            menu_item(p, "Select all", None, Some("Ctrl+A"), false).on_press(|s: &mut App| {
                                select_all(s);
                                s.menu = None;
                            }),
                        );
                        h += MENU_ROW_H;
                    }
                    let root = s.root.to_string_lossy().into_owned();
                    if !cloud::is_cloud(&root) {
                        let shell_target = shellmenu::Target {
                            paths: vec![root.clone()],
                            background: true,
                        };
                        let (shell_rows, shell_h) = shell_menu_rows(s, p, &shell_target, None);
                        rows.extend(shell_rows);
                        h += shell_h;
                    }
                    rows.push(
                        menu_item(p, "Customize context menu…", Some(Ico::More), None, false).on_press(|s: &mut App| {
                            open_customize(s, None, MenuScope::Background);
                        }),
                    );
                    h += MENU_ROW_H;
                }
                CtxScope::Place => {
                    rows.push(
                        menu_item(p, "Open", Some(Ico::Open), None, false).on_press(move |s: &mut App| {
                            navigate(s, target);
                            s.menu = None;
                        }),
                    );
                    h += MENU_ROW_H;
                    rows.push(menu_sep(p));
                    h += 9.0;
                    let path = place_path(target).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
                    let has_path = !path.is_empty();
                    let fav = is_favorite(s, &path);
                    let hideable = (3..=8).contains(&target);
                    let place_hidden = s.hidden_places.contains(&target);
                    if menu_visible(s, "favorite") {
                        let fp = path.clone();
                        rows.push(
                            menu_item(p, if fav { "Remove from favorites" } else { "Add to favorites" }, Some(Ico::Star), None, !has_path)
                                .on_press(move |s: &mut App| {
                                    toggle_favorite(s, &fp);
                                    s.menu = None;
                                }),
                        );
                        h += MENU_ROW_H;
                    }
                    if menu_visible(s, "pin") && hideable {
                        rows.push(
                            menu_item(p, if place_hidden { "Pin to sidebar" } else { "Remove from sidebar" }, Some(Ico::Pin), None, false)
                                .on_press(move |s: &mut App| {
                                    if let Some(i) = s.hidden_places.iter().position(|&x| x == target) {
                                        s.hidden_places.remove(i);
                                    } else {
                                        s.hidden_places.push(target);
                                    }
                                    s.menu = None;
                                }),
                        );
                        h += MENU_ROW_H;
                    }
                    let copy = path.clone();
                    rows.push(
                        menu_item(p, "Copy path", None, None, !has_path).on_press_tx(move |s: &mut App, tx: &mut Tx| {
                            if !copy.is_empty() {
                                tx.copy(copy.clone());
                                s.notice = "Path copied to clipboard".into();
                            }
                            s.menu = None;
                        }),
                    );
                    h += MENU_ROW_H;
                }
                CtxScope::Favorite => {
                    let path = s.favorites.get(target).cloned().unwrap_or_default();
                    let is_dir = Path::new(&path).is_dir();
                    let open = path.clone();
                    rows.push(
                        menu_item(p, "Open", Some(Ico::Open), None, false).on_press(move |s: &mut App| {
                            if is_dir {
                                go(s, PathBuf::from(&open));
                            }
                            s.menu = None;
                        }),
                    );
                    h += MENU_ROW_H;
                    let fp = path.clone();
                    rows.push(
                        menu_item(p, "Remove from favorites", Some(Ico::Star), None, false).on_press(move |s: &mut App| {
                            toggle_favorite(s, &fp);
                            s.menu = None;
                        }),
                    );
                    h += MENU_ROW_H;
                    let copy = path.clone();
                    rows.push(
                        menu_item(p, "Copy path", None, None, false).on_press_tx(move |s: &mut App, tx: &mut Tx| {
                            tx.copy(copy.clone());
                            s.notice = "Path copied to clipboard".into();
                            s.menu = None;
                        }),
                    );
                    h += MENU_ROW_H;
                }
                CtxScope::Pinned => {
                    let path = s.pinned.get(target).cloned().unwrap_or_default();
                    let open = path.clone();
                    rows.push(
                        menu_item(p, "Open", Some(Ico::Open), None, false).on_press(move |s: &mut App| {
                            go(s, PathBuf::from(&open));
                            s.menu = None;
                        }),
                    );
                    h += MENU_ROW_H;
                    let pp = path.clone();
                    rows.push(
                        menu_item(p, "Remove from sidebar", Some(Ico::Pin), None, false).on_press(move |s: &mut App| {
                            toggle_pin(s, &pp);
                            s.menu = None;
                        }),
                    );
                    h += MENU_ROW_H;
                    let copy = path.clone();
                    rows.push(
                        menu_item(p, "Copy path", None, None, false).on_press_tx(move |s: &mut App, tx: &mut Tx| {
                            tx.copy(copy.clone());
                            s.notice = "Path copied to clipboard".into();
                            s.menu = None;
                        }),
                    );
                    h += MENU_ROW_H;
                    // A pinned drive keeps the drive's own cache item.
                    if let Some(loc) = cloud::Loc::parse(&path).filter(|l| l.is_root()) {
                        cloudui::cache_menu_item(s, p, &loc.account, &mut rows, &mut h);
                    }
                }
                CtxScope::Cloud => cloudui::drive_menu(s, p, target, &mut rows, &mut h),
                CtxScope::Volume => {
                    if let Some(volume) = s.volumes.get(target).cloned() {
                        rows.push(
                            menu_item(p, "Open", Some(Ico::Open), None, false).on_press({
                                let path = volume.path.clone();
                                move |s: &mut App| {
                                    go(s, path.clone());
                                    s.menu = None;
                                }
                            }),
                        );
                        h += MENU_ROW_H;
                        let copy = volume.path.to_string_lossy().into_owned();
                        rows.push(
                            menu_item(p, "Copy path", None, None, false).on_press_tx(
                                move |s: &mut App, tx: &mut Tx| {
                                    tx.copy(copy.clone());
                                    s.notice = "Path copied to clipboard".into();
                                    s.menu = None;
                                },
                            ),
                        );
                        h += MENU_ROW_H;
                        if volume.is_ejectable() {
                            let title = volume.title();
                            let path = volume.path.clone();
                            rows.push(
                                menu_item(p, "Eject", Some(Ico::Eject), None, false).on_press(
                                    move |s: &mut App| match volumes::eject(&path) {
                                        Ok(()) => s.notice = format!("{title} ejected"),
                                        Err(e) => s.notice = e,
                                    },
                                ),
                            );
                            h += MENU_ROW_H;
                        }
                    }
                }
            }
        }
    }

    let mw = match &menu {
        Menu::Context { .. } | Menu::Drop { kind: DropMenu::More, .. } => MENU_W_WIDE,
        _ => MENU_W,
    };
    let x = ax.clamp(8.0, (ww - mw - 8.0).max(8.0));
    let y = ay.clamp(8.0, (wh - h - 8.0).max(8.0));
    // The panel's padding sits above the first row.
    s.openwith_anchor.set(openwith_row.map(|top| [x, mw, y + 4.0 + top]));
    // The menu opens out of the point it was asked for: a short fade, a
    // slight grow from that corner and a few points of travel toward it, on
    // the decelerate curve. Keyed by that point, so a second right-click
    // elsewhere opens a fresh menu there rather than sliding the old one over.
    // Rune turns this into a plain fade under Reduce Motion.
    let (ox, oy) = menu_origin(x, y, ax, ay);
    let rise = if oy > 0.5 { 6.0 } else { -6.0 };
    // The panel swallows a press on its own padding so a near miss neither
    // picks an item nor dismisses. Outside it, the body scrim (see `content`)
    // closes the menu and keeps the press from the rows behind.
    let panel = style_panel(
        col()
            .key(format!("menu-panel@{}x{}", ax.round(), ay.round()))
            .absolute(x, y)
            .w(mw)
            .py(4.0)
            .px(4.0)
            .origin(ox, oy)
            .transition(
                Transition::offset(0.0, rise)
                    .combined(Transition::scale(0.96))
                    .combined(Transition::opacity()),
            )
            .transition_motion(
                Curve::tween(MENU_ENTER, DECELERATE),
                Curve::tween(MENU_EXIT, Easing::EASE_IN),
            ),
        s,
        p,
    );
    panel.on_press(|_s: &mut App| {}).children(rows)
}

/// The "Open with" submenu: beside the right-click menu's row, the apps that
/// open the file (the one in use today first, then the rest the system
/// recommends, then the others it knows), and "Choose another app".
fn openwith_overlay(s: &App, p: Paint) -> El {
    let none = || el().key("openwith-none");
    let Some(menu_at) = s.openwith_sub else { return none() };
    let Some(Menu::Context { scope: CtxScope::Item, x, y, .. }) = s.menu.as_ref() else {
        return none();
    };
    if (*x, *y) != menu_at || shell_held(s) {
        return none();
    }
    let (Some([menu_x, menu_w, row_y]), Some(list)) = (s.openwith_anchor.get(), s.openwith_list.as_ref()) else {
        return none();
    };
    let win = s.rect_window.get();
    let (ww, wh) = (win[2], win[3]);

    let mut apps: Vec<El> = Vec::new();
    let mut apps_h = 0.0;
    let mut tail: Vec<El> = Vec::new();
    let mut tail_h = 0.0;
    match &list.data {
        None => {
            apps.push(menu_item(p, "Looking for apps…", None, None, true));
            apps_h += MENU_ROW_H;
        }
        Some(data) => {
            let default = data.default_app.clone();
            let is_default = |id: &str| default.as_deref() == Some(id);
            let mut order: Vec<usize> = (0..data.apps.len()).collect();
            // Stable: the default, then the recommended apps, then the rest,
            // each group in the order the system gave.
            order.sort_by_key(|&i| (!is_default(&data.apps[i].id), !data.apps[i].recommended));
            let mut was_recommended = true;
            for i in order {
                let app = &data.apps[i];
                if was_recommended && !app.recommended && !apps.is_empty() {
                    apps.push(menu_sep(p));
                    apps_h += 9.0;
                }
                was_recommended = app.recommended;
                let (path, id) = (list.path.clone(), app.id.clone());
                apps.push(
                    menu_app_item(p, &app.name, list.icons.get(i).and_then(Option::as_ref), is_default(&app.id))
                        .on_press(move |s: &mut App| {
                            s.menu = None;
                            record_recent(s, &path);
                            launch_with(s, &path, &id);
                        }),
                );
                apps_h += MENU_ROW_H;
            }
            if !apps.is_empty() {
                tail.push(menu_sep(p));
                tail_h += 9.0;
            }
        }
    }
    let path = list.path.clone();
    let name = Path::new(&path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    // Its own hover handler: the submenu's last row must not close itself.
    tail.push(
        menu_item(p, "Choose another app", Some(Ico::Grid), None, false)
            .on_hover(|s: &mut App| s.openwith_close_at = None)
            .on_press(move |s: &mut App| choose_another_app(s, path.clone(), name.clone())),
    );
    tail_h += MENU_ROW_H;

    // A long list scrolls inside a submenu that fits the window.
    let room = (wh - 16.0 - 8.0 - tail_h).max(MENU_ROW_H * 3.0);
    let list_h = apps_h.min(room);
    let h = 8.0 + list_h + tail_h;
    let mw = MENU_W;
    let right = menu_x + menu_w - 4.0;
    let sx = if right + mw <= ww - 8.0 { right } else { (menu_x - mw + 4.0).max(8.0) };
    // The first app lines up with the row it came from.
    let sy = (row_y - 4.0).clamp(8.0, (wh - h - 8.0).max(8.0));
    let from_left = sx < menu_x;
    let mut body = col()
        .key("openwith-apps")
        .w_full()
        .h(list_h)
        .children(apps);
    if apps_h > list_h {
        body = body.scroll(ScrollSpec { stick_bottom: false });
    }
    let panel = style_panel(
        col()
            .key(format!("openwith-panel@{}x{}", menu_at.0.round(), menu_at.1.round()))
            .absolute(sx, sy)
            .w(mw)
            .py(4.0)
            .px(4.0)
            .origin(if from_left { 1.0 } else { 0.0 }, 0.0)
            .transition(
                Transition::offset(if from_left { 6.0 } else { -6.0 }, 0.0)
                    .combined(Transition::opacity()),
            )
            .transition_motion(
                Curve::tween(MENU_ENTER, DECELERATE),
                Curve::tween(MENU_EXIT, Easing::EASE_IN),
            ),
        s,
        p,
    );
    // Reaching the submenu keeps it open; a press on its padding does nothing.
    panel
        .on_hover_change(|s: &mut App, inside: bool, _tx: &mut Tx| {
            if inside {
                s.openwith_close_at = None;
            }
        })
        .on_press(|_s: &mut App| {})
        .child(body)
        .children(tail)
}

/// Open the customize dialog on a menu. `item` is the file or folder it was
/// opened from, whose own items Windows lists.
fn open_customize(s: &mut App, item: Option<String>, tab: MenuScope) {
    s.customize_open = true;
    s.customize_item = item;
    s.customize_tab = tab;
    s.customize_expanded = vec![LYRE_GROUP.to_string()];
    s.menu = None;
}

/// The group of Lyre's own items in the customize list.
const LYRE_GROUP: &str = "Lyre";

/// One row of the customize list.
#[derive(Debug)]
struct CustomLine {
    id: String,
    label: String,
    shown: bool,
    /// The state this item has before the person ever touched it.
    default_on: bool,
}

/// One owner's items: Lyre itself, Windows, or another program.
#[derive(Debug)]
struct CustomGroup {
    owner: String,
    lines: Vec<CustomLine>,
}

/// Windows' items under their groups, in menu order, a submenu's items named
/// with the submenu levels between them and their group.
fn push_shell_lines(s: &App, groups: &mut Vec<CustomGroup>, items: &[shellmenu::Item], prefix: &str) {
    for item in items {
        let label = if prefix.is_empty() {
            item.label.clone()
        } else {
            format!("{prefix} › {}", item.label)
        };
        if !item.children.is_empty() {
            // The group already carries the top submenu's name.
            let inner = if prefix.is_empty() && item.group == item.label { String::new() } else { label };
            push_shell_lines(s, groups, &item.children, &inner);
            continue;
        }
        let line = CustomLine {
            id: item.id.clone(),
            label,
            shown: item_shown(s, &item.id, false),
            default_on: false,
        };
        match groups.iter_mut().find(|group| group.owner == item.group) {
            Some(group) => {
                if !group.lines.iter().any(|known| known.id == line.id) {
                    group.lines.push(line);
                }
            }
            None => groups.push(CustomGroup {
                owner: item.group.clone(),
                lines: vec![line],
            }),
        }
    }
}

/// Everything the dialog's current tab can turn on or off: Lyre's own items
/// first, then, once Windows' menu has been read, every item it holds, grouped
/// by owner with Windows' own last.
fn customize_groups(s: &App) -> Vec<CustomGroup> {
    let mine: Vec<CustomLine> = CUSTOM_ITEMS
        .iter()
        .filter(|(_, _, scope)| *scope == s.customize_tab)
        .map(|(id, label, _)| CustomLine {
            id: id.to_string(),
            label: label.to_string(),
            shown: item_shown(s, id, true),
            default_on: true,
        })
        .collect();
    let mut groups = vec![CustomGroup {
        owner: LYRE_GROUP.into(),
        lines: mine,
    }];
    if !s.shell_menu {
        return groups;
    }
    let target = customize_target(s);
    if let Some(built) = s.shell_built.as_ref().filter(|built| built.target == target) {
        let mut theirs = Vec::new();
        push_shell_lines(s, &mut theirs, &built.items, "");
        theirs.sort_by_key(|group| group.owner == shellmenu::WINDOWS_GROUP);
        groups.extend(theirs);
    }
    groups
}

/// A tri-state owner switch: on when every item it owns is shown, off when none
/// is, and mixed otherwise.
fn group_state(lines: &[CustomLine]) -> Option<bool> {
    let mut any_on = false;
    let mut any_off = false;
    for line in lines {
        if line.shown { any_on = true } else { any_off = true }
    }
    match (any_on, any_off) {
        (true, false) => Some(true),
        (false, true) => Some(false),
        _ => None,
    }
}

/// The tick box for an owner: filled when all of its items are on, a minus when
/// only some are, empty when none is.
fn tri_switch(p: Paint, state: Option<bool>) -> El {
    let box_el = el()
        .w(18.0)
        .h(18.0)
        .radius(4.0)
        .border(p.hair, p.menu_line)
        .center();
    match state {
        Some(true) => box_el
            .fill(p.accent_fill)
            .child(ico(p, Ico::Check, 12.0, p.accent_ink)),
        None => box_el.child(el().w(8.0).h(2.0).radius(1.0).fill(p.accent_fill)),
        Some(false) => box_el,
    }
}

/// A customize-list tick box, filled when on.
fn custom_check(p: Paint, on: bool) -> El {
    el().size(17.0, 17.0)
        .radius(4.0)
        .border(p.hair, p.menu_line)
        .fill(if on { p.accent_fill } else { Color::TRANSPARENT })
        .center()
        .child(if on {
            ico(p, Ico::Check, 12.0, p.accent_ink)
        } else {
            el().size(12.0, 12.0)
        })
}

/// One item row inside an owner group.
fn custom_line(p: Paint, line: &CustomLine) -> El {
    let id = line.id.clone();
    let default_on = line.default_on;
    row()
        .w_full()
        .h(30.0)
        .px(22.0)
        .gap(10.0)
        .radius(4.0)
        .fill(Color::TRANSPARENT)
        .hover(p.hover)
        .items_center()
        .child(custom_check(p, line.shown))
        .child(
            text(line.label.as_str())
                .font(UI_TEXT)
                .color(p.text)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .on_press(move |s: &mut App| toggle_menu_item(s, &id, default_on))
}

/// Open a closed group or close an open one.
fn toggle_customize_group(s: &mut App, owner: &str) {
    if let Some(at) = s.customize_expanded.iter().position(|name| name == owner) {
        s.customize_expanded.remove(at);
    } else {
        s.customize_expanded.push(owner.to_string());
    }
}

/// One owner's block: a header that opens and closes it on a click, its
/// tri-state switch, and its items once open.
fn customize_group(s: &App, p: Paint, group: &CustomGroup) -> El {
    let open = s.customize_expanded.iter().any(|name| name == &group.owner);
    let state = group_state(&group.lines);
    let total = group.lines.len();
    let on = group.lines.iter().filter(|line| line.shown).count();

    // Flipping the owner sets every one of its items the same way.
    let targets: Vec<(String, bool)> = group
        .lines
        .iter()
        .map(|line| (line.id.clone(), line.default_on))
        .collect();
    let wanted = state != Some(true);
    let owner = group.owner.clone();
    let header = row()
        .key(format!("customize-head:{}", group.owner))
        .w_full()
        .h(28.0)
        .px(6.0)
        .gap(8.0)
        .radius(4.0)
        .hover(p.hover)
        .items_center()
        .child(
            text(if open { "▾" } else { "▸" })
                .font(CAPTION)
                .color(p.tertiary),
        )
        .child(
            text(group.owner.as_str())
                .font(GROUP_TEXT)
                .color(p.text)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(
            text(format!("{on}/{total}"))
                .font(CAPTION)
                .color(p.tertiary),
        )
        .child(tri_switch(p, state).on_press(move |s: &mut App| {
            for (id, default_on) in &targets {
                if item_shown(s, id, *default_on) != wanted {
                    toggle_menu_item(s, id, *default_on);
                }
            }
        }))
        .on_press(move |s: &mut App| toggle_customize_group(s, &owner));

    let mut block = col()
        .key(format!("customize-group:{}", group.owner))
        .w_full()
        .gap(2.0)
        .child(header);
    if open {
        for line in &group.lines {
            block = block.child(custom_line(p, line));
        }
    }
    block
}

/// The switch that lets Lyre read Windows' menu, and what that read is doing.
fn shell_menu_switch(s: &App, p: Paint) -> El {
    let mut lines = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(
            text("Show items from Windows and other apps")
                .font(UI_TEXT)
                .color(p.text),
        );
    let status = if !s.shell_menu {
        "Lists what Explorer's menu has, such as Bitdefender's scan or 7-Zip. Lyre loads those apps' menu extensions to read it.".to_string()
    } else if let Some(err) = &s.shell_error {
        err.clone()
    } else if s.shell_pending.is_some() {
        "Reading Windows' menu…".to_string()
    } else {
        "Turned-on items appear in Lyre's menu, below its own.".to_string()
    };
    lines = lines.child(text(status).font(CAPTION).color(p.tertiary));
    row()
        .key("customize-shell")
        .w_full()
        .px(6.0)
        .py(6.0)
        .gap(10.0)
        .radius(4.0)
        .hover(p.hover)
        .items_center()
        .child(custom_check(p, s.shell_menu))
        .child(lines)
        .on_press(|s: &mut App| {
            s.shell_menu = !s.shell_menu;
            s.shell_built = None;
            s.shell_pending = None;
            s.shell_error = None;
        })
}

/// One tab of the customize dialog.
fn customize_tab(s: &App, p: Paint, tab: MenuScope, label: &str) -> El {
    let on = s.customize_tab == tab;
    row()
        .key(format!("customize-tab:{label}"))
        .h(30.0)
        .px(14.0)
        .radius(4.0)
        .fill(if on { p.rail_sel } else { Color::TRANSPARENT })
        .hover(p.hover)
        .center()
        .child(
            text(label)
                .font(if on { GROUP_TEXT } else { UI_TEXT })
                .color(p.text),
        )
        .on_press(move |s: &mut App| s.customize_tab = tab)
}

/// A modal dialog toggling which context-menu items appear; choices persist.
/// Floating panels need a translucent fill for `backdrop_blur` to show: the
/// blur is drawn first and the fill laid over it, so an opaque fill hides it.
fn panel_fill(s: &App, p: Paint) -> Color {
    if s.theme == theme::Theme::Custom {
        theme::panel_fill(p.menu, &s.custom)
    } else {
        p.menu
    }
}

fn panel_blur(s: &App) -> Option<f32> {
    if s.theme == theme::Theme::Custom {
        theme::panel_blur(&s.custom)
    } else {
        None
    }
}

fn panel_border(s: &App, p: Paint) -> Color {
    if s.theme == theme::Theme::Custom {
        theme::panel_border(p.menu_line, s.dark, &s.custom)
    } else {
        p.menu_line
    }
}

fn panel_shadows(s: &App) -> bool {
    if s.theme == theme::Theme::Custom {
        s.custom.fx_enabled && s.custom.fx_shadows
    } else {
        true
    }
}

fn style_panel(mut panel: El, s: &App, p: Paint) -> El {
    panel = panel.fill(panel_fill(s, p)).radius(p.radius);
    let border = panel_border(s, p);
    if border.a > 0.0 {
        panel = panel.border(p.hair, border);
    }
    if let Some(sigma) = panel_blur(s) {
        panel = panel.backdrop_blur(sigma);
    }
    if panel_shadows(s) {
        // Fluent's flyout elevation: a soft key shadow that lifts the panel,
        // and a tight ambient one that crisps its edge. One heavy blur read
        // as a smudge, darkest of all in dark mode.
        let (key, ambient) = if s.dark { (0.28, 0.24) } else { (0.14, 0.12) };
        panel = panel
            .shadow(8.0, 16.0, Color::BLACK.alpha(key))
            .shadow(0.0, 2.0, Color::BLACK.alpha(ambient));
    }
    panel
}

/// Apply a stored custom accent, if it parses. Shared by the hex field's
/// Enter submit, Apply button, and Done.
fn apply_custom_hex(s: &mut App) {
    let raw = s.custom_hex.text.trim();
    let normalized = if raw.starts_with('#') {
        raw.to_string()
    } else {
        format!("#{raw}")
    };
    if let Some(color) = rune::color::hex(&normalized) {
        s.custom.accent = color.alpha(1.0);
        s.custom_hex.text = s.custom.accent_hex();
        s.custom_hex_invalid = false;
        if s.theme != theme::Theme::Custom {
            set_theme(s, theme::Theme::Custom);
        }
    } else {
        s.custom_hex_invalid = true;
    }
}

fn reset_custom_theme(s: &mut App) {
    s.custom.reset();
    s.custom_hex.text = s.custom.accent_hex();
    s.custom_hex_invalid = false;
    set_theme(s, theme::Theme::Custom);
}

fn custom_slider(
    p: Paint,
    key: &'static str,
    label: &'static str,
    value_text: String,
    frac: f32,
    on_change: fn(&mut App, f32),
) -> El {
    let frac = frac.clamp(0.0, 1.0);
    let mut thumb_row = row().w_full().h(12.0).items_center();
    if frac > 0.001 {
        thumb_row = thumb_row.child(el().grow(frac).h(1.0));
    }
    thumb_row = thumb_row.child(
        el().size(12.0, 12.0)
            .radius(6.0)
            .fill(p.accent_fill)
            .border(1.5, p.menu),
    );
    if frac < 0.999 {
        thumb_row = thumb_row.child(el().grow((1.0 - frac).max(0.001)).h(1.0));
    }

    let track = el()
        .key(key)
        .w_full()
        .h(20.0)
        .cursor(rune::Cursor::Pointer)
        .child(
            el().pin(Some(6.0), Some(8.0), Some(6.0), None)
                .h(4.0)
                .radius(2.0)
                .fill(p.field_line)
                .child(el().w_frac(frac).h_full().radius(2.0).fill(p.accent_fill)),
        )
        .child(el().pin(Some(0.0), Some(4.0), Some(0.0), None).h(12.0).child(thumb_row))
        .on_drag(move |s: &mut App, d: &mut rune::Drag, tx: &mut Tx| {
            tx.instant();
            if matches!(d.phase, Phase::Down | Phase::Move) && !d.cancelled() {
                let next = ((d.x - 6.0) / (d.w - 12.0).max(1.0)).clamp(0.0, 1.0);
                on_change(s, next);
            }
        });

    col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(
            row()
                .w_full()
                .items_center()
                .child(text(label).font(CAPTION).color(p.secondary))
                .child(el().grow(1.0))
                .child(text(value_text).font(CAPTION).color(p.tertiary)),
        )
        .child(track)
}

/// The Custom appearance panel: presets, accent color, light/dark base, surface
/// tint, panel opacity, blur strength, window backdrop, corners, and effects.
fn custom_colors_overlay(s: &App, p: Paint) -> El {
    if !s.custom_open {
        return el().key("custom-none");
    }
    let current_hex = s.custom.accent_hex();
    let pill_r = p.radius.min(6.0);

    // 1. Curated presets + Reset pill
    let mut presets_wrap = row().w_full().flex_wrap().gap(5.0);
    for preset in theme::ThemePreset::ALL {
        let preset_theme = preset.to_custom_theme();
        let active = s.custom.dark == preset_theme.dark
            && current_hex.eq_ignore_ascii_case(preset.accent_hex)
            && (s.custom.surface_tint - preset_theme.surface_tint).abs() < 0.005
            && (s.custom.panel_opacity - preset_theme.panel_opacity).abs() < 0.005
            && (s.custom.blur_radius - preset_theme.blur_radius).abs() < 0.5
            && s.custom.backdrop == preset_theme.backdrop
            && s.custom.corners == preset_theme.corners;
        let preset_copy = *preset;
        presets_wrap = presets_wrap.child(
            row()
                .key(format!("custom-preset-{}", preset.id))
                .h(23.0)
                .px(8.0)
                .radius(pill_r)
                .fill(if active { p.accent_fill } else { p.pill_off })
                .border(p.hair, if active { p.accent_fill } else { p.field_line })
                .hover(p.hover)
                .center()
                .child(
                    text(preset.label)
                        .font(CAPTION)
                        .color(if active { p.accent_ink } else { p.text }),
                )
                .on_press(move |s: &mut App| {
                    s.custom = preset_copy.to_custom_theme();
                    s.custom_hex.text = s.custom.accent_hex();
                    s.custom_hex_invalid = false;
                    set_theme(s, theme::Theme::Custom);
                }),
        );
    }

    // 2. Accent swatches (Slate replaces #000000) + live preview dot + hex input + Apply
    let swatches_hex = [
        "#4cc2ff", "#0078d4", "#7b68ee", "#e81123", "#ff8c00", "#107c10", "#c239b3", "#64748b",
    ];
    let mut swatches = row().w_full().gap(7.0).items_center();
    for hex in swatches_hex {
        let chosen = current_hex.eq_ignore_ascii_case(hex);
        swatches = swatches.child(
            el()
                .key(format!("custom-swatch-{hex}"))
                .w(24.0)
                .h(24.0)
                .radius(4.0)
                .fill(c(hex))
                .border(
                    p.hair * if chosen { 2.5 } else { 1.0 },
                    if chosen { p.text } else { p.field_line },
                )
                .on_press(move |s: &mut App| {
                    if let Some(color) = rune::color::hex(hex) {
                        s.custom.accent = color.alpha(1.0);
                    }
                    s.custom_hex.text = hex.to_string();
                    s.custom_hex_invalid = false;
                    if s.theme != theme::Theme::Custom {
                        set_theme(s, theme::Theme::Custom);
                    }
                }),
        );
    }
    swatches = swatches
        .child(el().grow(1.0))
        .child(
            el().key("custom-accent-preview")
                .w(24.0)
                .h(24.0)
                .radius(12.0)
                .fill(s.custom.accent)
                .border(p.hair, p.text),
        )
        .child(text(current_hex.as_str()).font(CAPTION).color(p.tertiary));

    let hex_row = row()
        .w_full()
        .h(28.0)
        .radius(4.0)
        .fill(p.field)
        .border(
            p.hair * if s.custom_hex_invalid { 1.5 } else { 1.0 },
            if s.custom_hex_invalid { c("#e81123") } else { p.field_line },
        )
        .pl(10.0)
        .pr(3.0)
        .gap(6.0)
        .items_center()
        .child(
            text_input(&s.custom_hex, UI_TEXT)
                .key("custom-hex")
                .grow(1.0)
                .min_w(0.0)
                .single_line()
                .color(p.text)
                .placeholder("#4cc2ff", p.tertiary)
                .on_edit(|s: &mut App| &mut s.custom_hex)
                .on_submit(|s: &mut App, _tx: &mut Tx| apply_custom_hex(s)),
        )
        .child(if s.custom_hex_invalid {
            text("Invalid hex").font(CAPTION).color(c("#e81123"))
        } else {
            el()
        })
        .child(
            row()
                .key("custom-hex-apply")
                .h(22.0)
                .px(10.0)
                .radius(3.0)
                .fill(p.pill_off)
                .border(p.hair, p.field_line)
                .hover(p.hover)
                .center()
                .child(text("Apply").font(CAPTION).color(p.text))
                .on_press(|s: &mut App| apply_custom_hex(s)),
        );

    // 3. Base (Light / Dark) & Corners (Sharp / Standard / Rounded)
    let radio_pill = |key: &'static str, label: &'static str, picked: bool, dark_val: bool| {
        row()
            .key(key)
            .h(26.0)
            .px(10.0)
            .gap(6.0)
            .radius(pill_r)
            .fill(if picked { p.row_sel } else { p.pill_off })
            .border(p.hair, if picked { p.sel_line } else { p.field_line })
            .hover(p.hover)
            .items_center()
            .child(radio_dot(p, picked))
            .child(text(label).font(CAPTION).color(p.text))
            .on_press(move |s: &mut App| {
                s.custom.dark = dark_val;
                set_theme(s, theme::Theme::Custom);
            })
    };

    let mut corner_pills = row().gap(4.0).items_center();
    for style in theme::CornerStyle::ALL {
        let active = s.custom.corners == style;
        corner_pills = corner_pills.child(
            row()
                .key(format!("custom-corner-{}", style.as_str()))
                .h(26.0)
                .px(10.0)
                .radius(pill_r)
                .fill(if active { p.accent_fill } else { p.pill_off })
                .border(p.hair, if active { p.accent_fill } else { p.field_line })
                .hover(p.hover)
                .center()
                .child(
                    text(style.label())
                        .font(CAPTION)
                        .color(if active { p.accent_ink } else { p.text }),
                )
                .on_press(move |s: &mut App| {
                    s.custom.corners = style;
                }),
        );
    }

    let base_and_corners = row()
        .w_full()
        .gap(14.0)
        .items_start()
        .child(
            col()
                .gap(4.0)
                .child(text("Base").font(CAPTION).color(p.secondary))
                .child(
                    row()
                        .gap(6.0)
                        .items_center()
                        .child(radio_pill("custom-base-light", "Light", !s.custom.dark, false))
                        .child(radio_pill("custom-base-dark", "Dark", s.custom.dark, true)),
                ),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .child(text("Corners").font(CAPTION).color(p.secondary))
                .child(corner_pills),
        );

    // 4. Surface tint (0%–25%) & Panel opacity (50%–100%) sliders
    let tint_frac = (s.custom.surface_tint - theme::SURFACE_TINT_MIN)
        / (theme::SURFACE_TINT_MAX - theme::SURFACE_TINT_MIN);
    let opacity_frac = (s.custom.panel_opacity - theme::PANEL_OPACITY_MIN)
        / (theme::PANEL_OPACITY_MAX - theme::PANEL_OPACITY_MIN);
    let sliders_row = row()
        .w_full()
        .gap(16.0)
        .items_center()
        .child(custom_slider(
            p,
            "custom-tint-slider",
            "Surface tint",
            format!("{}%", (s.custom.surface_tint * 100.0).round() as u32),
            tint_frac,
            |s, frac| {
                s.custom.surface_tint = (theme::SURFACE_TINT_MIN
                    + frac * (theme::SURFACE_TINT_MAX - theme::SURFACE_TINT_MIN))
                    .clamp(theme::SURFACE_TINT_MIN, theme::SURFACE_TINT_MAX);
            },
        ))
        .child(custom_slider(
            p,
            "custom-opacity-slider",
            "Panel opacity",
            format!("{}%", (s.custom.panel_opacity * 100.0).round() as u32),
            opacity_frac,
            |s, frac| {
                s.custom.panel_opacity = (theme::PANEL_OPACITY_MIN
                    + frac * (theme::PANEL_OPACITY_MAX - theme::PANEL_OPACITY_MIN))
                    .clamp(theme::PANEL_OPACITY_MIN, theme::PANEL_OPACITY_MAX);
            },
        ));

    // 5. Blur strength segmented pills
    let blur_levels = [("Off", 0.0f32), ("Subtle", 6.0), ("Medium", 12.0), ("Strong", 20.0)];
    let active_blur = if !s.custom.fx_frosted || s.custom.blur_radius <= 0.0 {
        0.0
    } else if s.custom.blur_radius <= 9.0 {
        6.0
    } else if s.custom.blur_radius <= 16.0 {
        12.0
    } else {
        20.0
    };
    let mut blur_pills = row().w_full().gap(6.0).items_center();
    for (label, radius) in blur_levels {
        let active = (active_blur - radius).abs() < 0.5;
        blur_pills = blur_pills.child(
            row()
                .key(format!("custom-blur-{}", label.to_ascii_lowercase()))
                .grow(1.0)
                .h(24.0)
                .radius(pill_r)
                .fill(if active { p.accent_fill } else { p.pill_off })
                .border(p.hair, if active { p.accent_fill } else { p.field_line })
                .hover(p.hover)
                .center()
                .child(
                    text(label)
                        .font(CAPTION)
                        .color(if active { p.accent_ink } else { p.text }),
                )
                .on_press(move |s: &mut App| {
                    s.custom.blur_radius = radius;
                    s.custom.fx_frosted = radius > 0.0;
                }),
        );
    }

    // 6. Window backdrop segmented pills + restart note if needed
    let mut backdrop_pills = row().w_full().gap(6.0).items_center();
    for style in theme::BackdropStyle::ALL {
        let active = s.custom.backdrop == style;
        backdrop_pills = backdrop_pills.child(
            row()
                .key(format!("custom-backdrop-{}", style.as_str()))
                .grow(1.0)
                .h(24.0)
                .radius(pill_r)
                .fill(if active { p.accent_fill } else { p.pill_off })
                .border(p.hair, if active { p.accent_fill } else { p.field_line })
                .hover(p.hover)
                .center()
                .child(
                    text(style.label())
                        .font(CAPTION)
                        .color(if active { p.accent_ink } else { p.text }),
                )
                .on_press(move |s: &mut App| {
                    s.custom.backdrop = style;
                    sync_backdrop(s);
                }),
        );
    }
    let needs_restart_note = s.custom.backdrop != theme::BackdropStyle::Opaque
        && !s.startup_transparent
        && !cfg!(target_os = "macos");

    // 7. Effects toggles (2x2 grid)
    let toggle_row = |label: &'static str, on: bool, key: &'static str, mutate: fn(&mut App)| {
        row()
            .key(key)
            .grow(1.0)
            .min_w(0.0)
            .h(24.0)
            .px(8.0)
            .gap(8.0)
            .radius(4.0)
            .hover(p.hover)
            .press(p.press)
            .items_center()
            .child(check_box(p, on))
            .child(text(label).font(UI_TEXT).color(p.text))
            .on_press(move |s: &mut App| mutate(s))
    };

    let effects_grid = col()
        .w_full()
        .gap(2.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(toggle_row("Effects on", s.custom.fx_enabled, "custom-fx-on", |s| {
                    s.custom.fx_enabled = !s.custom.fx_enabled;
                    sync_backdrop(s);
                }))
                .child(toggle_row("Frosted blur", s.custom.fx_frosted, "custom-fx-frost", |s| {
                    s.custom.fx_frosted = !s.custom.fx_frosted;
                    if s.custom.fx_frosted && s.custom.blur_radius <= 0.0 {
                        s.custom.blur_radius = 12.0;
                    }
                })),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(toggle_row("Soft shadows", s.custom.fx_shadows, "custom-fx-shadow", |s| {
                    s.custom.fx_shadows = !s.custom.fx_shadows;
                }))
                .child(toggle_row("Panel borders", s.custom.fx_borders, "custom-fx-border", |s| {
                    s.custom.fx_borders = !s.custom.fx_borders;
                })),
        );

    let wh = s.rect_window.get()[3];
    let scroll_max_h = if wh > 0.0 { (wh - 96.0).clamp(200.0, 500.0) } else { 495.0 };

    let mut body_col = col()
        .key("custom-scroll")
        .w_full()
        .max_h(scroll_max_h)
        .scroll(ScrollSpec { stick_bottom: false })
        .gap(5.0)
        .child(
            row()
                .w_full()
                .items_center()
                .child(text("Presets").font(CAPTION).color(p.secondary))
                .child(el().grow(1.0))
                .child(
                    row()
                        .key("custom-presets-reset")
                        .h(20.0)
                        .px(8.0)
                        .radius(4.0)
                        .hover(p.hover)
                        .center()
                        .child(text("Reset").font(CAPTION).color(p.secondary))
                        .on_press(|s: &mut App| reset_custom_theme(s)),
                ),
        )
        .child(presets_wrap)
        .child(text("Accent").font(CAPTION).color(p.secondary))
        .child(swatches)
        .child(hex_row)
        .child(base_and_corners)
        .child(sliders_row)
        .child(text("Blur strength").font(CAPTION).color(p.secondary))
        .child(blur_pills)
        .child(text("Window backdrop").font(CAPTION).color(p.secondary))
        .child(backdrop_pills);
    if needs_restart_note {
        body_col = body_col.child(
            text("Restart Lyre to enable window transparency")
                .font(CAPTION)
                .color(p.tertiary),
        );
    }
    body_col = body_col
        .child(text("Effects").font(CAPTION).color(p.secondary))
        .child(effects_grid);

    let panel = style_panel(
        col()
            .key("custom-panel")
            .w(516.0)
            .px(16.0)
            .py(12.0)
            .gap(8.0)
            .on_press(|_s: &mut App| {}),
        s,
        p,
    )
    .child(text("Custom appearance").font(TILE_TEXT).color(p.text))
    .child(body_col)
    .child(
        row()
            .w_full()
            .items_center()
            .gap(8.0)
            .child(
                row()
                    .key("custom-reset")
                    .h(28.0)
                    .px(14.0)
                    .radius(pill_r)
                    .fill(p.field)
                    .border(p.hair, p.field_line)
                    .hover(p.hover)
                    .center()
                    .child(text("Reset").font(UI_TEXT).color(p.text))
                    .on_press(|s: &mut App| reset_custom_theme(s)),
            )
            .child(el().grow(1.0))
            .child(
                row()
                    .key("custom-done")
                    .h(28.0)
                    .px(18.0)
                    .radius(pill_r)
                    .fill(p.accent_fill)
                    .hover(p.hover)
                    .center()
                    .child(text("Done").font(UI_TEXT).color(p.accent_ink))
                    .on_press(|s: &mut App| {
                        apply_custom_hex(s);
                        s.custom_hex_invalid = false;
                        s.custom_open = false;
                    }),
            ),
    );

    el()
        .key("custom-overlay")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(Color::BLACK.alpha(0.08))
        .on_press(|s: &mut App| {
            s.custom_hex_invalid = false;
            s.custom_open = false;
        })
        .center()
        .child(panel)
}

fn customize_dialog(s: &App, p: Paint) -> El {
    if !s.customize_open {
        return el().key("customize-none");
    }
    let groups = customize_groups(s);
    let mut list = col().key("customize-list").w_full().gap(10.0);
    let mut groups = groups.iter();
    // Lyre's own items, then the switch for Windows' items, then those.
    if let Some(lyre) = groups.next() {
        list = list.child(customize_group(s, p, lyre));
    }
    // Only Windows has a menu of other programs' items to read.
    if cfg!(target_os = "windows") {
        list = list.child(shell_menu_switch(s, p));
    }
    for group in groups {
        list = list.child(customize_group(s, p, group));
    }

    let panel = style_panel(
        col()
            .key("customize-panel")
            .w(560.0)
            .px(16.0)
            .py(16.0)
            .gap(12.0)
            .on_press(|_s: &mut App| {}),
        s,
        p,
    )
    .child(text("Customize context menu").font(TILE_TEXT).color(p.text))
    .child(
        row()
            .key("customize-tabs")
            .gap(4.0)
            .child(customize_tab(s, p, MenuScope::Items, "Files and folders"))
            .child(customize_tab(s, p, MenuScope::Background, "Empty space")),
    )
    .child(
        text("Click a group to open it. Tick the items the menu should show.")
            .font(CAPTION)
            .color(p.tertiary),
    )
    .child(
        col()
            .key("customize-scroll")
            .w_full()
            .h(430.0)
            .scroll(ScrollSpec { stick_bottom: false })
            .child(list),
    )
    .child(
        row().w_full().items_center()
            .child(el().grow(1.0))
            .child(
                row()
                    .key("customize-done")
                    .h(30.0)
                    .px(18.0)
                    .radius(4.0)
                    .fill(p.accent_fill)
                    .hover(p.hover)
                    .center()
                    .child(text("Done").font(UI_TEXT).color(p.accent_ink))
                    .on_press(|s: &mut App| s.customize_open = false),
            ),
    );

    el().key("customize-overlay")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(Color::BLACK.alpha(if s.dark { 0.18 } else { 0.10 }))
        .on_press(|s: &mut App| s.customize_open = false)
        .center()
        .child(panel)
}

/// One button a dialog can show. The view draws the dialog's buttons from
/// `dialog_buttons` and the keyboard presses them by the same index, so neither
/// can offer something the other does not have.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DialogButton {
    Cancel,
    /// The dialog's own verb: Delete, Create, OK.
    Confirm,
    KeepBoth,
    Overwrite,
    MakeDefault,
    Install,
    ChooseApp,
    Open,
    Close,
}

fn close_dialog(s: &mut App) {
    if matches!(s.dialog.take(), Some(Dialog::PasteConflict { .. })) && s.op_rx.is_none() {
        let staged = std::mem::take(&mut s.drop_staged);
        osdrag::release(&staged);
    }
}

/// The buttons of `dialog`, in the order they are drawn and walked. A dialog's
/// buttons depend only on the dialog itself, so the row and the keyboard agree.
fn dialog_buttons(dialog: Option<&Dialog>) -> Vec<DialogButton> {
    match dialog {
        Some(Dialog::Delete { .. })
        | Some(Dialog::BinDelete { .. })
        | Some(Dialog::BinEmpty)
        | Some(Dialog::Rename { .. })
        | Some(Dialog::NewFolder { .. })
        | Some(Dialog::NewFile { .. }) => vec![DialogButton::Cancel, DialogButton::Confirm],
        Some(Dialog::PasteConflict { .. }) => {
            vec![DialogButton::Cancel, DialogButton::KeepBoth, DialogButton::Overwrite]
        }
        Some(Dialog::DefaultManager) => vec![DialogButton::Cancel, DialogButton::MakeDefault],
        Some(Dialog::Update) => vec![DialogButton::Cancel, DialogButton::Install],
        Some(Dialog::OpenWith { data, .. }) => {
            // The same two conditions the row is drawn under: the system's
            // picker where the app cannot set a default, and Open only when
            // there is an application to open with.
            let mut buttons = vec![DialogButton::Cancel];
            if data.as_ref().is_some_and(|d| d.default_via_picker) {
                buttons.push(DialogButton::ChooseApp);
            }
            if data.as_ref().is_some_and(|d| !d.apps.is_empty()) {
                buttons.push(DialogButton::Open);
            }
            buttons
        }
        Some(Dialog::Properties(_)) => vec![DialogButton::Close],
        None => Vec::new(),
    }
}

fn dialog_button_label(s: &App, button: DialogButton) -> String {
    match button {
        DialogButton::Cancel => "Cancel".into(),
        DialogButton::Confirm => match s.dialog.as_ref() {
            Some(Dialog::Delete { permanent: true, .. })
            | Some(Dialog::BinDelete { .. }) => "Delete permanently".into(),
            Some(Dialog::BinEmpty) => "Empty Recycle Bin".into(),
            Some(Dialog::Delete { .. }) => "Delete".into(),
            Some(Dialog::NewFolder { .. }) | Some(Dialog::NewFile { .. }) => "Create".into(),
            _ => "OK".into(),
        },
        DialogButton::KeepBoth => "Keep both".into(),
        DialogButton::Overwrite => "Overwrite".into(),
        DialogButton::MakeDefault => "Make default".into(),
        DialogButton::Install => {
            if s.update_installing { "Installing…".into() } else { "Install".into() }
        }
        DialogButton::ChooseApp => "Choose another app…".into(),
        DialogButton::Open => "Open".into(),
        DialogButton::Close => "Close".into(),
    }
}

/// Whether the button carries the accent fill: one per dialog, the one Enter
/// presses when the dialog opens.
fn dialog_button_primary(button: DialogButton) -> bool {
    !matches!(
        button,
        DialogButton::Cancel | DialogButton::KeepBoth | DialogButton::ChooseApp
    )
}

/// Where the keyboard starts in a dialog: on its primary button, as Windows does.
fn dialog_default_focus(buttons: &[DialogButton]) -> usize {
    buttons
        .iter()
        .position(|button| dialog_button_primary(*button))
        .unwrap_or(0)
}

/// The button the keyboard is on, clamped to a dialog whose buttons changed.
fn dialog_focus_index(s: &App, len: usize) -> usize {
    s.dialog_focus.min(len.saturating_sub(1))
}

/// Open a dialog with the keyboard on its primary button.
fn open_dialog(s: &mut App, dialog: Dialog) {
    let buttons = dialog_buttons(Some(&dialog));
    s.dialog_focus = dialog_default_focus(&buttons);
    s.dialog = Some(dialog);
}

/// Press one of the dialog's buttons. The press handlers and the keyboard call
/// this, so a button does the same thing however it is pressed.
fn press_dialog_button(s: &mut App, button: DialogButton) {
    match button {
        DialogButton::Cancel | DialogButton::Close => {
            // The update dialog is not dismissable while it downloads: its
            // progress is the only sign that anything is happening.
            if matches!(s.dialog, Some(Dialog::Update)) && s.update_busy {
                return;
            }
            close_dialog(s);
        }
        DialogButton::Confirm => match s.dialog.as_ref() {
            Some(Dialog::Delete { .. }) => {
                let Some(Dialog::Delete { permanent, paths }) = s.dialog.take() else { return };
                start_delete(s, if permanent { fileops::DeleteMode::Permanent } else { fileops::DeleteMode::Trash }, paths);
            }
            Some(Dialog::BinDelete { .. }) => {
                let Some(Dialog::BinDelete { item }) = s.dialog.take() else { return };
                start_bin_purge(s, Some(vec![item]));
            }
            Some(Dialog::BinEmpty) => {
                s.dialog = None;
                start_bin_purge(s, None);
            }
            Some(Dialog::Rename { .. }) => commit_rename(s),
            Some(Dialog::NewFolder { .. }) => commit_new_folder(s),
            Some(Dialog::NewFile { .. }) => commit_new_file(s),
            _ => {}
        },
        DialogButton::KeepBoth | DialogButton::Overwrite => {
            let Some(Dialog::PasteConflict { mode, sources, target }) = s.dialog.take() else {
                return;
            };
            let conflict = if button == DialogButton::Overwrite {
                fileops::Conflict::Overwrite
            } else {
                fileops::Conflict::Rename
            };
            start_paste(s, mode, conflict, sources, target);
        }
        DialogButton::MakeDefault => {
            match defaultmanager::make_default() {
                Ok(state) => {
                    // Win+E follows the default even with Lyre closed; the More
                    // menu turns that off. Win+E does not exist off Windows.
                    let _ = winkey::set_agent(true);
                    s.notice = if state.dialogs {
                        "Lyre now opens folders and other apps' Open and Save dialogs".into()
                    } else {
                        "Lyre now opens folders".into()
                    };
                }
                Err(e) => s.notice = e,
            }
            s.dialog = None;
        }
        DialogButton::Install => {
            if !s.update_busy {
                start_update_install(s);
            }
        }
        DialogButton::ChooseApp => {
            let Some(Dialog::OpenWith { path, .. }) = s.dialog.as_ref() else { return };
            let path = path.clone();
            if let Err(e) = shell::open_with_picker(&path) {
                s.notice = e;
            }
            s.dialog = None;
        }
        DialogButton::Open => {
            let Some(Dialog::OpenWith { path, selected, remember, data, .. }) = s.dialog.as_ref()
            else {
                return;
            };
            let (path, selected) = (path.clone(), selected.clone());
            let via_picker = data.as_ref().is_some_and(|d| d.default_via_picker);
            let remember = *remember;
            if let Some(id) = selected {
                s.dialog = None;
                apply_open_with(s, &path, &id, remember && !via_picker);
            }
        }
    }
}

fn dialog_button(p: Paint, label: &str, primary: bool, focused: bool) -> El {
    let b = row()
        .h(32.0)
        .px(16.0)
        .radius(4.0)
        .fill(if primary { p.accent_fill } else { p.field })
        .border(p.hair, if primary { p.accent_fill } else { p.field_line })
        .hover(p.hover)
        .center()
        .child(text(label).font(UI_TEXT).color(if primary { p.accent_ink } else { p.text }));
    // The keyboard sits on one button; the ring says which, so Enter is never a
    // guess. It is drawn a little clear of the fill so both remain visible.
    if focused {
        b.border(p.hair * 2.0, if primary { p.accent_ink } else { p.accent })
    } else {
        b
    }
}

/// The dialog's buttons as one row, each pressing what the keyboard would.
fn dialog_buttons_el(s: &App, p: Paint) -> El {
    let buttons = dialog_buttons(s.dialog.as_ref());
    let focused = dialog_focus_index(s, buttons.len());
    let mut row_el = row().key("dialog-buttons").gap(8.0).items_center();
    for (index, button) in buttons.iter().copied().enumerate() {
        let label = dialog_button_label(s, button);
        row_el = row_el.child(
            dialog_button(p, &label, dialog_button_primary(button), index == focused)
                .key(format!("dialog-button-{index}"))
                .on_press(move |s: &mut App| press_dialog_button(s, button)),
        );
    }
    row_el
}

/// The radio mark an "Open with" row carries: a ring, filled in when chosen.
fn radio_dot(p: Paint, picked: bool) -> El {
    let ring = if picked { p.accent_fill } else { p.tertiary };
    let dot = el()
        .w(16.0)
        .h(16.0)
        .radius(8.0)
        .border(p.hair * 2.0, ring)
        .center();
    if picked {
        dot.child(el().w(8.0).h(8.0).radius(4.0).fill(p.accent_fill))
    } else {
        dot
    }
}

/// The tick box beside "Always use this application".
fn check_box(p: Paint, on: bool) -> El {
    let mark = el()
        .w(16.0)
        .h(16.0)
        .radius(3.0)
        .border(p.hair * 2.0, if on { p.accent_fill } else { p.tertiary })
        .center();
    if on {
        mark.fill(p.accent_fill).child(ico(p, Ico::Check, 11.0, p.accent_ink))
    } else {
        mark
    }
}

/// One label/value line of the Properties dialog.
fn property_row(p: Paint, label: &str, value: &str) -> El {
    row()
        .w_full()
        .gap(12.0)
        .items_center()
        .child(text(label).font(CAPTION).color(p.tertiary).w(92.0))
        .child(
            text(value)
                .font(UI_TEXT)
                .color(p.text)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
}

/// A version number in a small rounded chip; the offered one in the accent.
fn version_pill(p: Paint, version: &str, new: bool) -> El {
    let (fill, line, ink) = if new {
        (p.accent_fill.alpha(0.18), p.accent.alpha(0.45), p.accent)
    } else {
        (p.field, p.field_line, p.secondary)
    };
    row()
        .px(7.0)
        .py(1.0)
        .radius(4.0)
        .fill(fill)
        .border(p.hair, line)
        .child(text(version).font(CAPTION).color(ink))
}

/// The release notes as a scrolling column: section headings, paragraphs and
/// bulleted items, with bold, code and link text styled inline.
fn release_notes_el(p: Paint, blocks: &[updates::NoteBlock], max_h: f32) -> El {
    let prose = |line: &updates::Inline, color: Color| {
        let spans = line
            .marks
            .iter()
            .map(|&(start, end, mark)| match mark {
                updates::Mark::Bold => Span::new(start, end).weight(600.0).color(p.text),
                updates::Mark::Code => Span::new(start, end).mono().bg(p.line, 2.0).color(p.text),
                updates::Mark::Link => Span::new(start, end).color(p.accent),
            })
            .collect::<Vec<_>>();
        text(line.text.as_str()).font(UI_TEXT).color(color).w_full().wrap().spans(spans)
    };
    let mut list = col()
        .key("update-notes")
        .w_full()
        .max_h(max_h)
        .px(14.0)
        .py(12.0)
        .gap(8.0)
        .scroll(ScrollSpec { stick_bottom: false });
    for (index, block) in blocks.iter().enumerate() {
        list = list.child(match block {
            updates::NoteBlock::Heading(title) => {
                let heading = text(title.as_str()).font(TILE_TEXT).color(p.text);
                // Space above a section, not above the first line.
                if index == 0 { heading } else { heading.mt(6.0) }
            }
            updates::NoteBlock::Paragraph(line) => prose(line, p.secondary),
            updates::NoteBlock::Bullet(line) => row()
                .w_full()
                .gap(10.0)
                .items_start()
                .child(el().w(5.0).h(5.0).mt(8.0).radius(2.5).fill(p.accent))
                .child(col().grow(1.0).min_w(0.0).child(prose(line, p.secondary))),
        });
    }
    list
}

/// The modal dialog: delete confirmation, paste conflict, rename or new folder.
fn dialog_overlay(s: &App, p: Paint) -> El {
    let Some(dialog) = &s.dialog else {
        return el().key("dialog-none");
    };
    let base = || {
        style_panel(
            col()
                .key("dialog-panel")
                .w(420.0)
                .px(20.0)
                .py(18.0)
                .gap(14.0)
                .on_press(|_s: &mut App| {}),
            s,
            p,
        )
    };
    let panel = match dialog {
        Dialog::Delete { permanent, paths } => {
            let n = paths.len();
            let plural = if n == 1 { "" } else { "s" };
            let (title, msg) = if *permanent {
                ("Permanently delete?", format!("Permanently delete {n} item{plural}? This cannot be undone."))
            } else if paths.iter().any(|p| cloudui::is_cloud_path(p)) {
                let bin = cloudui::trash_name(s, paths);
                ("Delete from the drive?", format!("Move {n} item{plural} to {bin}? You can restore it there."))
            } else {
                ("Move to trash?", format!("Move {n} item{plural} to the trash? You can restore it later."))
            };
            base()
                .child(text(title).font(TILE_TEXT).color(p.text))
                .child(text(msg.as_str()).font(UI_TEXT).color(p.secondary))
                .child(
                    row().w_full().gap(8.0).child(el().grow(1.0))
                        .child(dialog_buttons_el(s, p)),
                )
        }
        Dialog::BinDelete { item } => {
            let name = Path::new(&item.original)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| item.original.to_string_lossy().into_owned());
            let msg = format!("Permanently delete \"{name}\" from the Recycle Bin? This cannot be undone.");
            base()
                .child(text("Permanently delete?").font(TILE_TEXT).color(p.text))
                .child(text(msg.as_str()).font(UI_TEXT).color(p.secondary).w_full().wrap())
                .child(
                    row().w_full().gap(8.0).child(el().grow(1.0))
                        .child(dialog_buttons_el(s, p)),
                )
        }
        Dialog::BinEmpty => {
            base()
                .child(text("Empty Recycle Bin?").font(TILE_TEXT).color(p.text))
                .child(
                    text("Permanently delete everything in the Recycle Bin? This cannot be undone.")
                        .font(UI_TEXT)
                        .color(p.secondary)
                        .w_full()
                        .wrap(),
                )
                .child(
                    row().w_full().gap(8.0).child(el().grow(1.0))
                        .child(dialog_buttons_el(s, p)),
                )
        }
        Dialog::PasteConflict { .. } => {
            base()
                .child(text("Replace or keep both?").font(TILE_TEXT).color(p.text))
                .child(text("An item with the same name already exists in this folder.").font(UI_TEXT).color(p.secondary))
                .child(
                    row().w_full().gap(8.0).child(el().grow(1.0))
                        .child(dialog_buttons_el(s, p)),
                )
        }
        Dialog::Rename { edit, .. } => {
            base()
                .child(text("Rename").font(TILE_TEXT).color(p.text))
                .child(
                    row()
                        .w_full()
                        .h(FIELD_H)
                        .radius(4.0)
                        .fill(p.field)
                        .border(p.hair, p.field_line)
                        .px(10.0)
                        .items_center()
                        .child(
                            text_input(edit, UI_TEXT)
                                .key("dialog-edit")
                                .grow(1.0)
                                .min_w(0.0)
                                .single_line()
                                .color(p.text)
                                .on_edit(|s: &mut App| match &mut s.dialog {
                                    Some(Dialog::Rename { edit, .. }) => edit,
                                    _ => unreachable!(),
                                })
                                .on_submit(|s: &mut App, _tx: &mut Tx| commit_rename(s)),
                        ),
                )
                .child(
                    row().w_full().gap(8.0).child(el().grow(1.0))
                        .child(dialog_buttons_el(s, p)),
                )
        }
        Dialog::NewFolder { edit, .. } | Dialog::NewFile { edit, .. } => {
            let title = if matches!(dialog, Dialog::NewFile { .. }) { "New file" } else { "New folder" };
            base()
                .child(text(title).font(TILE_TEXT).color(p.text))
                .child(
                    row()
                        .w_full()
                        .h(FIELD_H)
                        .radius(4.0)
                        .fill(p.field)
                        .border(p.hair, p.field_line)
                        .px(10.0)
                        .items_center()
                        .child(
                            text_input(edit, UI_TEXT)
                                .key("dialog-edit")
                                .grow(1.0)
                                .min_w(0.0)
                                .single_line()
                                .color(p.text)
                                .on_edit(|s: &mut App| match &mut s.dialog {
                                    Some(Dialog::NewFolder { edit, .. }) | Some(Dialog::NewFile { edit, .. }) => edit,
                                    _ => unreachable!(),
                                })
                                .on_submit(|s: &mut App, _tx: &mut Tx| {
                                    if matches!(s.dialog, Some(Dialog::NewFile { .. })) {
                                        commit_new_file(s)
                                    } else {
                                        commit_new_folder(s)
                                    }
                                }),
                        ),
                )
                .child(
                    row().w_full().gap(8.0).child(el().grow(1.0))
                        .child(dialog_buttons_el(s, p)),
                )
        }
        Dialog::DefaultManager => {
            base()
                .child(text("Open folders with Lyre?").font(TILE_TEXT).color(p.text))
                .child(
                    text(if cfg!(windows) {
                        "Lyre can open folders instead of your current file manager, and show other apps' Open and Save dialogs. This changes a few per-user settings and can be undone at any time from the More menu."
                    } else {
                        "Lyre can open folders instead of your current file manager. This changes a few per-user settings and can be undone at any time from the More menu."
                    })
                        .font(UI_TEXT)
                        .color(p.secondary)
                        .w_full()
                        .wrap(),
                )
                .child(
                    row().w_full().gap(8.0).items_center()
                        .child(
                            text("Don't ask again")
                                .font(CAPTION)
                                .color(p.tertiary)
                                .on_press(|s: &mut App| {
                                    s.prompt_default_manager = false;
                                    s.dialog = None;
                                }),
                        )
                        .child(el().grow(1.0))
                        .child(dialog_buttons_el(s, p)),
                )
        }
        Dialog::Update => {
            let offer = s.update_offer.clone();
            let busy = s.update_busy;
            let installing = s.update_installing;
            let progress = s.update_progress;
            let wh = s.rect_window.get()[3];
            // The notes take what the window can spare around the header and
            // footer, and scroll past that, so every line can be read.
            let notes_max_h = if wh > 0.0 { (wh - 300.0).clamp(120.0, 360.0) } else { 300.0 };
            let mut panel = base().w(480.0).gap(16.0);
            let mut heading = col().grow(1.0).min_w(0.0).gap(4.0);
            match &offer {
                Some(o) => {
                    heading = heading
                        .child(text(format!("Lyre {} is available", o.version)).font(DIALOG_TITLE).color(p.text).truncate())
                        .child(
                            row()
                                .gap(6.0)
                                .items_center()
                                .child(text("You have").font(CAPTION).color(p.tertiary))
                                .child(version_pill(p, &o.current, false))
                                .child(ico(p, Ico::ChevronRight, 12.0, p.tertiary))
                                .child(version_pill(p, &o.version, true)),
                        );
                }
                None => heading = heading.child(text("Update available").font(DIALOG_TITLE).color(p.text)),
            }
            panel = panel.child(
                row()
                    .w_full()
                    .gap(14.0)
                    .items_center()
                    .child(
                        el().w(44.0)
                            .h(44.0)
                            .radius(10.0)
                            .fill(p.accent_fill.alpha(0.16))
                            .border(p.hair, p.accent.alpha(0.35))
                            .center()
                            .child(ico(p, Ico::Downloads, 22.0, p.accent)),
                    )
                    .child(heading),
            );
            let blocks = offer
                .as_ref()
                .and_then(|o| o.notes.as_deref())
                .map(updates::parse_notes)
                .unwrap_or_default();
            if !blocks.is_empty() {
                panel = panel.child(
                    col()
                        .w_full()
                        .gap(8.0)
                        .child(text("What's new").font(CAPTION).color(p.secondary))
                        .child(
                            col()
                                .w_full()
                                .radius(6.0)
                                .fill(p.field)
                                .border(p.hair, p.soft_line)
                                .child(release_notes_el(p, &blocks, notes_max_h)),
                        ),
                );
            }
            if busy {
                let frac = match progress {
                    Some((done, Some(total))) if total > 0 => (done as f64 / total as f64).min(1.0) as f32,
                    _ => 0.0,
                };
                let label = if installing {
                    "Installing…".to_string()
                } else {
                    match progress {
                        Some((_, Some(total))) if total > 0 => format!("{}%", (frac * 100.0) as u32),
                        Some((done, _)) => format!("{:.1} MB", done as f64 / 1_048_576.0),
                        None => "Downloading…".to_string(),
                    }
                };
                panel = panel.child(
                    row().w_full().gap(8.0).items_center()
                        .child(el().grow(1.0).h(6.0).radius(3.0).fill(p.line).child(el().w_frac(frac).h_full().radius(3.0).fill(p.accent_fill)))
                        .child(text(label.as_str()).font(CAPTION).color(p.secondary).min_w(56.0)),
                );
            }
            let mut footer = row().w_full().gap(8.0).items_center();
            if !busy {
                footer = footer.child(
                    text("Don't check at startup")
                        .font(CAPTION)
                        .color(p.tertiary)
                        .on_press(|s: &mut App| {
                            s.update_check_startup = false;
                            s.dialog = None;
                        }),
                );
            }
            panel.child(
                footer
                    .child(el().grow(1.0))
                    .child(dialog_buttons_el(s, p)),
            )
        }
        Dialog::OpenWith { path: file_path, name, data, selected, remember, .. } => {
            let picked = selected.clone();
            let kind_badge = data
                .as_ref()
                .filter(|d| !d.kind.is_empty())
                .map(|d| d.kind.clone());
            let mut header = row().w_full().items_center().gap(8.0).child(
                text(format!("Open “{name}”"))
                    .font(TILE_TEXT)
                    .color(p.text)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate(),
            );
            if let Some(kind) = kind_badge {
                header = header.child(
                    row()
                        .px(7.0)
                        .py(2.0)
                        .radius(4.0)
                        .fill(p.field)
                        .border(p.hair, p.line)
                        .child(text(kind).font(CAPTION).color(p.secondary)),
                );
            }
            let mut panel = base()
                .child(header)
                .child(el().w_full().h(p.hair).fill(p.line));
            let mut loaded: Option<&openwith::OpenWith> = None;
            match data {
                None => {
                    panel = panel.child(
                        row()
                            .w_full()
                            .py(12.0)
                            .child(text("Looking for applications…").font(UI_TEXT).color(p.secondary)),
                    );
                }
                Some(d) => {
                    loaded = Some(d);
                    if let Some(reason) = &d.unsupported {
                        panel = panel.child(
                            text(reason.as_str()).font(UI_TEXT).color(p.secondary).w_full().wrap(),
                        );
                    } else if d.apps.is_empty() {
                        let kind = if d.kind.is_empty() {
                            String::new()
                        } else {
                            format!("{} ", d.kind)
                        };
                        panel = panel.child(
                            text(format!(
                                "No registered application says it can open {kind}files. Use Choose another app to pick one."
                            ))
                            .font(UI_TEXT)
                            .color(p.secondary)
                            .w_full()
                            .wrap(),
                        );
                    } else {
                        let default_id = d.default_app.clone();
                        let mut list = col()
                            .key("openwith-list")
                            .w_full()
                            .gap(4.0)
                            .max_h(280.0)
                            .scroll(ScrollSpec { stick_bottom: false });
                        let icons = s
                            .openwith_list
                            .as_ref()
                            .filter(|list| list.path == *file_path)
                            .map(|list| list.icons.as_slice())
                            .unwrap_or(&[]);
                        for (index, app) in d.apps.iter().enumerate() {
                            let icon = match icons.get(index).and_then(Option::as_ref) {
                                Some(pixels) => el().size(20.0, 20.0).pixels(pixels),
                                None => ico(p, Ico::App, 18.0, p.secondary),
                            };
                            let id = app.id.clone();
                            let dbl_id = app.id.clone();
                            let dbl_path = file_path.clone();
                            let is_default = default_id.as_deref() == Some(app.id.as_str());
                            let is_selected = picked.as_deref() == Some(app.id.as_str());
                            let mut item = row()
                                .w_full()
                                .h(36.0)
                                .px(10.0)
                                .gap(10.0)
                                .radius(6.0)
                                .fill(if is_selected { p.row_sel } else { Color::TRANSPARENT })
                                .border(p.hair, if is_selected { p.focus_line } else { Color::TRANSPARENT })
                                .items_center()
                                .hover(p.hover)
                                .press(p.press)
                                .child(radio_dot(p, is_selected))
                                .child(el().w(20.0).center().child(icon))
                                .child(
                                    text(app.name.as_str())
                                        .font(UI_TEXT)
                                        .color(p.text)
                                        .grow(1.0)
                                        .min_w(0.0)
                                        .truncate(),
                                )
                                .on_press(move |s: &mut App| {
                                    if let Some(Dialog::OpenWith { selected, .. }) = &mut s.dialog {
                                        *selected = Some(id.clone());
                                    }
                                })
                                .on_double_press(move |s: &mut App| {
                                    s.dialog = None;
                                    apply_open_with(s, &dbl_path, &dbl_id, false);
                                });
                            if is_default {
                                item = item.child(
                                    row()
                                        .px(6.0)
                                        .py(2.0)
                                        .radius(4.0)
                                        .fill(p.accent.alpha(0.14))
                                        .child(text("Default").font(CAPTION).color(p.accent)),
                                );
                            }
                            list = list.child(item);
                        }
                        panel = panel.child(list);
                    }
                }
            }

            let via_picker = loaded.is_some_and(|d| d.default_via_picker);
            let has_apps = loaded.is_some_and(|d| !d.apps.is_empty());

            // This writes the system's default. Where only the system's picker
            // may (Windows), that picker is the way, so there is no box.
            if has_apps && !via_picker {
                let label = match loaded.filter(|d| !d.kind.is_empty()) {
                    Some(d) => format!("Always use this application to open {} files", d.kind),
                    None => "Always use this application for these files".to_string(),
                };
                panel = panel.child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .radius(4.0)
                        .items_center()
                        .hover(p.hover)
                        .child(check_box(p, *remember))
                        .child(
                            text(label)
                                .font(CAPTION)
                                .color(p.secondary)
                                .grow(1.0)
                                .min_w(0.0)
                                .wrap(),
                        )
                        .on_press(|s: &mut App| {
                            if let Some(Dialog::OpenWith { remember, .. }) = &mut s.dialog {
                                *remember = !*remember;
                            }
                        }),
                );
            }

            let buttons = dialog_buttons(s.dialog.as_ref());
            let focus = dialog_focus_index(s, buttons.len());
            let mut footer = row().w_full().gap(8.0).items_center();
            if let Some(ci) = buttons.iter().position(|b| *b == DialogButton::ChooseApp) {
                let label = dialog_button_label(s, DialogButton::ChooseApp);
                footer = footer.child(
                    dialog_button(p, &label, false, ci == focus)
                        .on_press(|s: &mut App| press_dialog_button(s, DialogButton::ChooseApp)),
                );
            }
            footer = footer.child(el().grow(1.0));
            for (i, &button) in buttons.iter().enumerate() {
                if button == DialogButton::ChooseApp {
                    continue;
                }
                let label = dialog_button_label(s, button);
                let primary = dialog_button_primary(button);
                footer = footer.child(
                    dialog_button(p, &label, primary, i == focus)
                        .on_press(move |s: &mut App| press_dialog_button(s, button)),
                );
            }
            panel.child(footer)
        }
        Dialog::Properties(details) => {
            let mut rows = col()
                .key("properties-rows")
                .w_full()
                .gap(6.0)
                .child(property_row(p, "Type", &details.kind));
            if details.size > 0 {
                rows = rows.child(property_row(p, "Size", &details.size_label()));
            }
            if !details.location.is_empty() {
                rows = rows.child(property_row(p, "Location", &details.location));
            }
            for (label, at) in [
                ("Modified", details.modified_secs),
                ("Created", details.created_secs),
                ("Accessed", details.accessed_secs),
            ] {
                if let Some(at) = at {
                    rows = rows.child(property_row(p, label, &metadata::format_local_datetime(at)));
                }
            }
            // Whatever the type itself could tell us: dimensions, a text file's
            // shape, what a folder holds.
            for (label, value) in &details.extra {
                rows = rows.child(property_row(p, label, value));
            }
            base()
                .child(
                    text(format!("Properties: {}", details.name))
                        .font(TILE_TEXT)
                        .color(p.text)
                        .truncate(),
                )
                .child(
                    col()
                        .key("properties-scroll")
                        .w_full()
                        .max_h(320.0)
                        .scroll(ScrollSpec { stick_bottom: false })
                        .child(rows),
                )
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .child(el().grow(1.0))
                        .child(dialog_buttons_el(s, p)),
                )
        }
    };
    el().key("dialog-overlay")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(Color::BLACK.alpha(if s.dark { 0.18 } else { 0.10 }))
        .on_press(|s: &mut App| {
            if matches!(s.dialog, Some(Dialog::Update)) && s.update_busy {
                return;
            }
            close_dialog(s);
        })
        .center()
        .child(panel)
}

fn rail_item(
    s: &App,
    p: Paint,
    current: Place,
    index: usize,
    label: &str,
    chevron: bool,
    pin: bool,
) -> El {
    let active = current.index() == index;
    let ink = if active { p.text } else { p.secondary };
    let open = s.rail_open.contains(&index);

    // The row itself carries the press that opens the place, so the whole row is
    // a target: on the body alone, the padding and the spacer beside it were not,
    // and a press there did nothing. The chevron keeps its own press, which wins
    // where it is drawn, so expanding a list still does not navigate.
    let body = row()
        .grow(1.0)
        .min_w(0.0)
        .gap(8.0)
        .items_center()
        .child(place_glyph(index, 16.0))
        .child(text(label).font(ROW_TEXT).color(ink).grow(1.0).min_w(0.0).truncate());
    let body = if pin {
        body.child(ico(p, Ico::Pin, 10.0, p.tertiary))
    } else {
        body
    };

    let mut item = row()
        .key(format!("rail-{index}"))
        .on_drop_files(move |s: &mut App, files, tx: &mut Tx| {
            take_drop(s, place_path(index).map(DropTarget::Folder), files, tx);
        })
        .on_press_tx(move |s: &mut App, tx: &mut Tx| {
            navigate(s, index);
            tx.instant();
        })
        .w_full()
        .h(28.0)
        .radius(4.0)
        .fill(if active {
            p.rail_sel
        } else if drop_hot(s, &format!("rail-{index}")) {
            p.hover
        } else {
            Color::TRANSPARENT
        })
        .hover(p.hover)
        .px(8.0)
        .gap(8.0)
        .items_center()
        // Explorer's rail selection is a state, not a transition. Rune gives
        // every element a default opacity entrance and springs colour changes;
        // both read as a jump here, so this subtree lands immediately.
        .motion(Spring::NONE)
        .instant_changes();
    if active {
        item = item.border(p.hair, p.sel_line);
    }
    item = if chevron {
        let mark = if open { Ico::ChevronDown } else { Ico::ChevronRight };
        item.child(
            el()
                .w(11.0)
                .h_full()
                .fill(Color::TRANSPARENT)
                .center()
                .child(ico(p, mark, 9.0, p.tertiary))
                .on_press_tx(move |s: &mut App, tx: &mut Tx| {
                    toggle_rail(s, index);
                    tx.instant();
                }),
        )
    } else {
        item.child(el().w(11.0))
    };
    item.child(body)
        .on_secondary_press(move |s: &mut App, at: rune::PointerPress, _tx: &mut Tx| {
            s.menu = Some(Menu::Context { scope: CtxScope::Place, target: index, x: at.x, y: at.y });
        })
}

/// Open or close the list under a rail place. Drives come and go, so the volume
/// table is asked again each time This PC is opened rather than once at startup.
fn toggle_rail(s: &mut App, place: usize) {
    if let Some(at) = s.rail_open.iter().position(|open| *open == place) {
        s.rail_open.remove(at);
        return;
    }
    if place == 9 {
        refresh_volumes(s);
    }
    s.rail_open.push(place);
}

/// One row beneath an expanded rail place. A place with nothing to list says so
/// rather than leaving the chevron looking broken. `volume` is the index into
/// `s.volumes` when the row is a drive, so it can offer that drive's own menu.
fn rail_leaf(p: Paint, label: &str, path: Option<&str>, volume: Option<usize>) -> El {
    let leaf = row()
        .w_full()
        .h(24.0)
        .pl(31.0)
        .pr(8.0)
        .gap(6.0)
        .radius(4.0)
        .items_center()
        .child(
            text(label)
                .font(CAPTION)
                .color(p.secondary)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        );
    let leaf = match path {
        Some(path) => {
            let target = path.to_string();
            leaf.hover(p.hover)
                .on_press(move |s: &mut App| go(s, PathBuf::from(target.clone())))
        }
        None => leaf,
    };
    // The same menu This PC's cards offer, so a drive can be ejected from here
    // too rather than only from the view on the right.
    match volume {
        Some(index) => leaf.on_secondary_press(move |s: &mut App, at: rune::PointerPress, _tx: &mut Tx| {
            s.menu = Some(Menu::Context { scope: CtxScope::Volume, target: index, x: at.x, y: at.y });
        }),
        None => leaf,
    }
}

/// A pinned folder in the rail: opens its path, right-click offers unpin.
///
/// `owner` is the one pinned row that names the folder on screen, decided by
/// `nav_rail`. Passing it rather than testing each row is what stops two pins of
/// the same folder, saved with and without a trailing separator or in another
/// case, from lighting up together.
fn pinned_item(s: &App, p: Paint, owner: Option<usize>, pi: usize, path: &str) -> El {
    let active = owner == Some(pi);
    let ink = if active { p.text } else { p.secondary };
    let name = if cloud::is_cloud(path) { cloudui::display_name(s, path) } else { path_name(path) };
    let open = path.to_string();
    let mut item = row()
        .key(format!("pinned-{pi}"))
        .on_drop_files(move |s: &mut App, files, tx: &mut Tx| {
            let t = s.pinned.get(pi).cloned().map(|p| DropTarget::Folder(PathBuf::from(p)));
            take_drop(s, t, files, tx);
        })
        .w_full()
        .h(28.0)
        .radius(4.0)
        .fill(if active { p.rail_sel } else if drop_hot(s, &format!("pinned-{pi}")) { p.hover } else { Color::TRANSPARENT })
        .hover(p.hover)
        .px(8.0)
        .gap(8.0)
        .items_center()
        .motion(Spring::NONE)
        .instant_changes()
        .child(el().w(9.0))
        .child(cloudui::pin_glyph(s, path, 16.0).unwrap_or_else(|| folder(16.0, "#ffd66b", "#f0b232", "#d89427", None, p)))
        .child(text(name.as_str()).font(ROW_TEXT).color(ink).grow(1.0).min_w(0.0).truncate())
        .child(ico(p, Ico::Pin, 10.0, p.tertiary));
    if active {
        item = item.border(p.hair, p.sel_line);
    }
    item.on_press(move |s: &mut App| {
        if cloud::is_cloud(&open) {
            return cloudui::open_saved(s, &open);
        }
        go(s, PathBuf::from(&open));
    })
    .on_secondary_press(move |s: &mut App, at: rune::PointerPress, _tx: &mut Tx| {
        s.menu = Some(Menu::Context { scope: CtxScope::Pinned, target: pi, x: at.x, y: at.y });
    })
}

fn nav_rail(s: &App, p: Paint) -> El {
    // Resolved once for the six rows below, which all ask it.
    let home = home_dir();
    // Where the window actually is, which is the only input to the rail's
    // selection: one place, at most one lit row.
    let current = place_of(s.view, &s.root);
    // The one pinned row that names the folder on screen. Only a folder no
    // built-in place claims can select a pin, so This PC or Quick Access can
    // never sit lit beside one.
    let pinned_at = if current == Place::Folder {
        s.pinned.iter().position(|path| same_path(Path::new(path), &s.root))
    } else {
        None
    };
    let mut rail = with_chrome_material(
        col()
            .key("rail")
            .w(rail_width(s))
            .h_full()
            .fill(chrome_fill(s, p.content))
            .px(4.0),
        s,
    )
        .pt(6.0)
        .gap(1.0)
        .motion(Spring::NONE)
        .instant_changes()
        .child(rail_item(s, p, current, Place::QuickAccess.index(), "Quick Access", false, false))
        .child(rail_item(s, p, current, Place::Home.index(), "Home", false, false))
        .child(rail_item(s, p, current, Place::Gallery.index(), "Gallery", false, false))
        .child(el().w_full().h(p.hair).fill(p.soft_line).my(5.0).key("rail-sep-1"));
    for (place, label) in PLACE_FOLDERS {
        // A folder that is not on this machine is not offered, as the 0.2 rail
        // did not offer it: a row that can only answer "not available here" is
        // worse than no row.
        let offered = home.as_deref().is_some_and(|home| known::folder(home, label).is_some());
        if offered && !s.hidden_places.contains(&place.index()) {
            rail = rail.child(rail_item(s, p, current, place.index(), label, false, true));
        }
    }
    if !s.pinned.is_empty() {
        rail = rail.child(el().w_full().h(p.hair).fill(p.soft_line).my(5.0).key("rail-sep-pinned"));
        for (pi, path) in s.pinned.iter().enumerate() {
            rail = rail.child(pinned_item(s, p, pinned_at, pi, path));
        }
    }
    let mut rail = rail
        .child(el().w_full().h(p.hair).fill(p.soft_line).my(5.0).key("rail-sep-2"))
        .child(rail_item(s, p, current, Place::ThisPc.index(), "This PC", true, false));
    if s.rail_open.contains(&9) {
        if s.volumes.is_empty() {
            rail = rail.child(rail_leaf(p, "No drives found", None, None));
        }
        // The title is the volume's own: a label when it has one, otherwise the
        // kind of device, so an unnamed system drive reads "Local Disk (C:)".
        for (index, volume) in s.volumes.iter().enumerate() {
            let title = volume.title();
            let path = volume.path.to_string_lossy().into_owned();
            rail = rail.child(rail_leaf(p, &title, Some(&path), Some(index)));
        }
    }
    rail = rail.child(rail_item(s, p, current, Place::Cloud.index(), "Cloud", true, false));
    if s.rail_open.contains(&10) {
        if s.cloud.accounts.is_empty() {
            rail = rail.child(rail_leaf(p, "No cloud drives yet", None, None));
        }
        for account in &s.cloud.accounts {
            let uri = cloud::Loc::root(&account.id).to_uri();
            rail = rail.child(rail_leaf(p, &account.title(), Some(&uri), None));
            // The drive's synced folders follow it, as the real folders here.
            for root in s.cloud.syncs.iter().filter(|r| r.loc().is_some_and(|l| l.account == account.id)) {
                let name = format!("{} on this PC", cloudui::display_name(s, &root.remote));
                rail = rail.child(rail_leaf(p, &name, Some(&root.local.to_string_lossy()), None));
            }
        }
    }
    // The bin is a permanent place, like Quick Access: it has no folder on disk
    // and cannot be hidden away with the six ordinary folders.
    rail = rail.child(rail_item(s, p, current, Place::RecycleBin.index(), "Recycle Bin", false, false));
    let rail = rail.child(el().grow(1.0));
    row().key("rail-wrap")
        .h_full()
        .child(rail)
        .child(
            el().w(4.0)
                .h_full()
                .hover(p.hover)
                .on_drag(|s: &mut App, d: &mut rune::Drag, _tx: &mut Tx| match d.phase {
                    Phase::Down => d.data = s.rail_w,
                    Phase::Move => s.rail_w = (d.data + d.dx).clamp(120.0, 400.0),
                    _ => {}
                }),
        )
}

/// The Details columns as drawn.
///
/// The person's widths are honoured while they fit; a window too narrow to hold
/// them takes the difference out of all four in proportion, with a floor so a
/// column stays readable, rather than pushing the last two past its edge.
fn column_widths(s: &App) -> [f32; 4] {
    let room = (content_width(s) - COL_SEP_W * 4.0).max(120.0);
    let total: f32 = s.col_w.iter().sum();
    if total <= room {
        return s.col_w;
    }
    let share = room / total;
    let mut out = s.col_w.map(|w| (w * share).max(40.0));
    // Rounding up to the floors can still overshoot; take it back from the name,
    // which has the most to give.
    let sum: f32 = out.iter().sum();
    if sum > room {
        out[0] = (out[0] - (sum - room)).max(40.0);
    }
    out
}

fn column_header(p: Paint, cols: &[(&str, f32)], right_last: bool, separators: bool) -> El {
    let mut h = row().key("header").w_full().h(HEADER_H).items_center();
    for (i, (label, w)) in cols.iter().enumerate() {
        if i > 0 && separators {
            h = h.child(el().w(p.hair).h(16.0).fill(p.line));
        }
        let t = text(*label).font(CAPTION).color(p.secondary);
        h = h.child(
            col()
                .w(*w)
                .pl(12.0)
                .pr(8.0)
                .child(if right_last && i + 1 == cols.len() {
                    t.w_full().align(Align::End)
                } else {
                    t
                }),
        );
    }
    h.child(el().grow(1.0))
}

/// The Details column header with drag-resizable dividers. Each divider widens
/// the column to its left; the widths persist in `col_w`. The Size column gets
/// its own right-edge divider, as in Explorer, so all four columns resize.
fn details_header(s: &App, p: Paint) -> El {
    let labels = ["Name", "Date modified", "Type", "Size"];
    let widths = column_widths(s);
    let mut h = row().key("header").w_full().h(HEADER_H).items_center();
    for (i, label) in labels.iter().enumerate() {
        if i > 0 {
            h = h.child(column_divider(p, i - 1));
        }
        let t = text(*label).font(CAPTION).color(p.secondary);
        h = h.child(col().w(widths[i]).pl(12.0).pr(8.0).child(if i == 3 {
            t.w_full().align(Align::End)
        } else {
            t
        }));
    }
    h = h.child(column_divider(p, 3));
    if s.searching {
        h.child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .pl(12.0)
                .pr(8.0)
                .child(text("Location").font(CAPTION).color(p.secondary)),
        )
    } else {
        h.child(el().grow(1.0))
    }
}

/// A column divider: a hairline centred in a wider grab zone that resizes the
/// column to its left. `idx` is that column's index.
fn column_divider(p: Paint, idx: usize) -> El {
    el()
        .w(COL_SEP_W)
        .h_full()
        .hover(p.hover)
        .cursor(Cursor::ResizeColumn)
        .center()
        .child(el().w(p.hair).h(16.0).fill(p.line))
        .on_drag(move |s: &mut App, d: &mut rune::Drag, _tx: &mut Tx| match d.phase {
            Phase::Down => d.data = s.col_w[idx],
            Phase::Move => s.col_w[idx] = (d.data + d.dx).clamp(60.0, 600.0),
            _ => {}
        })
}

/// The Details row's width: the four columns and their separators, ending at
/// the Size column's right edge. Everything to its right is list background,
/// which is what a rubber-band drag needs to start on.
fn row_width(s: &App) -> f32 {
    column_widths(s).iter().sum::<f32>() + COL_SEP_W * 4.0
}

fn group_header(p: Paint, label: &str) -> El {
    row()
        .key(format!("group-{label}"))
        .w_full()
        .h(GROUP_H)
        .px(12.0)
        .gap(6.0)
        .items_center()
        .child(ico(p, Ico::ChevronDown, 10.0, p.secondary))
        .child(text(label).font(GROUP_TEXT).color(p.text))
}

/// Record a selection and the status-bar detail Explorer shows beside the count.
/// Whether a row's entry is part of the current selection.
fn is_selected(s: &App, ei: usize) -> bool {
    s.selected.contains(&ei)
}

/// The status-bar detail Explorer shows beside the count: one item's size, or
/// the number selected and their total.
fn update_selection_detail(s: &mut App) {
    describe_selection(s);
    pick_sync_name(s);
}

fn describe_selection(s: &mut App) {
    // A selection can outlive the row it named, when a refresh lands between the
    // press and this: only indices still in the underlying list are counted.
    // The visible-row count is not the right bound — with a filter active it
    // is smaller than the entry list and would hide selected items.
    let len = if s.searching {
        s.search_hits.len()
    } else {
        s.entries.len()
    };
    let selected: Vec<usize> = s.selected.iter().copied().filter(|&i| i < len).collect();
    let n = selected.len();
    if n == 0 {
        s.selection_detail.clear();
        return;
    }
    if n == 1 {
        let size = entry_by_index(s, selected[0]).size_label();
        s.selection_detail = if size.is_empty() {
            "1 item selected".into()
        } else {
            format!("1 item selected  {size}")
        };
    } else {
        let total: u64 = selected.iter().fold(0u64, |sum, &i| sum.saturating_add(entry_by_index(s, i).size));
        s.selection_detail = if total == 0 {
            format!("{n} items selected")
        } else {
            format!("{n} items selected  {}", format_size(total))
        };
    }
}

/// Plain click: select just this entry and make it the range anchor.
fn select_entry(s: &mut App, ei: usize) {
    s.menu = None;
    s.selected = vec![ei];
    s.focused = Some(ei);
    s.anchor = Some(ei);
    s.notice.clear();
    update_selection_detail(s);
}

/// Ctrl/Cmd-click: toggle this entry in the selection.
fn toggle_select(s: &mut App, ei: usize) {
    s.menu = None;
    if let Some(pos) = s.selected.iter().position(|&x| x == ei) {
        s.selected.remove(pos);
    } else {
        s.selected.push(ei);
    }
    s.focused = Some(ei);
    s.anchor = Some(ei);
    s.notice.clear();
    update_selection_detail(s);
}

/// The display row an entry index occupies, if it is on screen.
fn row_of(s: &App, ei: usize) -> Option<usize> {
    if s.searching {
        (ei < s.search_hits.len()).then_some(ei)
    } else {
        s.visible.iter().position(|&x| x == ei)
    }
}

/// The entry index a display row renders.
fn ei_at_row(s: &App, row: usize) -> usize {
    if s.searching {
        row
    } else {
        s.visible.get(row).copied().unwrap_or(row)
    }
}

/// Shift-click / Shift-arrow: select the row range from the anchor to here.
fn range_select(s: &mut App, ei: usize) {
    s.menu = None;
    let anchor = s.anchor.or(s.focused).unwrap_or(ei);
    if let (Some(a), Some(b)) = (row_of(s, anchor), row_of(s, ei)) {
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        s.selected = (lo..=hi).map(|r| ei_at_row(s, r)).collect();
    } else {
        s.selected = vec![ei];
    }
    s.focused = Some(ei);
    s.notice.clear();
    update_selection_detail(s);
}

/// A click with the live modifier state: plain, toggle (Cmd/Ctrl) or range (Shift).
fn click_select(s: &mut App, ei: usize, mods: rune::Mods) {
    if mods.shift {
        range_select(s, ei);
    } else if mods.cmd || mods.ctrl {
        toggle_select(s, ei);
    } else {
        select_entry(s, ei);
    }
}

/// Ctrl+A: every row on screen.
fn select_all(s: &mut App) {
    s.selected = (0..display_len(s)).map(|r| ei_at_row(s, r)).collect();
    s.focused = s.selected.last().copied();
    s.anchor = s.selected.first().copied();
    update_selection_detail(s);
}

fn clear_selection(s: &mut App) {
    s.selected.clear();
    s.focused = None;
    s.anchor = None;
    s.selection_detail.clear();
}

/// The display row the focus sits on, defaulting to the first.
fn focus_row(s: &App) -> usize {
    s.focused.and_then(|ei| row_of(s, ei)).unwrap_or(0)
}

/// Number of items per row in the active file view for Up/Down arrow navigation.
fn grid_columns(s: &App) -> usize {
    let (item_w, pad_x, gap) = if s.view == View::Gallery {
        (148.0_f32, 32.0_f32, 4.0_f32)
    } else if matches!(s.view, View::Files | View::Remote) {
        match s.mode {
            Mode::Grid => (106.0, 32.0, 8.0),
            Mode::List => (230.0, 24.0, 2.0),
            Mode::Tiles => (268.0, 32.0, 8.0),
            Mode::Details => return 1,
        }
    } else {
        return 1;
    };
    let vp_w = s.viewport_rect.get()[2];
    let room = if vp_w > 1.0 { vp_w } else { content_width(s) };
    let inner = (room - pad_x).max(item_w);
    ((inner + gap) / (item_w + gap)).floor().max(1.0) as usize
}

/// The element key a row is drawn under, per view, for scroll-into-view.
fn row_key(s: &App, row: usize) -> String {
    match s.mode {
        Mode::List => format!("litem-{row}"),
        Mode::Grid => format!("tile-{row}"),
        Mode::Tiles => format!("tileitem-{row}"),
        Mode::Details => format!("row-{row}"),
    }
}

/// Arrow-key navigation: move to a row, selecting plainly, extending with Shift,
/// or moving the focus alone with Ctrl/Cmd; then flash and reveal the row.
fn move_focus(s: &mut App, target: usize, mods: rune::Mods, tx: &mut Tx) {
    let len = display_len(s);
    if len == 0 {
        return;
    }
    let row = target.min(len - 1);
    let ei = ei_at_row(s, row);
    if mods.shift {
        range_select(s, ei);
    } else if mods.cmd || mods.ctrl {
        s.focused = Some(ei);
    } else {
        select_entry(s, ei);
    }
    s.reveal = Some(ei);
    s.reveal_at = Some(std::time::Instant::now());
    tx.scroll_into_view(row_key(s, row));
}

/// Record a marquee-able item's drawn rect, in window points, at its visible
/// row. `on_layout` reports `[x, y, w, h]`; the band stores the edges.
/// `tx.live_only()` keeps the report from re-running the view.
fn marquee_track(el: El, i: usize) -> El {
    el.on_layout_tx(move |s: &mut App, [x, y, w, h], tx| {
        let mut rects = s.marquee_rects.borrow_mut();
        if rects.len() <= i {
            rects.resize(i + 1, [0.0; 4]);
        }
        rects[i] = [x, y, x + w, y + h];
        tx.live_only();
    })
}

/// The context-menu target under a window point: the item whose recorded rect
/// contains it, or the background. The scrim uses this to move an open menu to
/// whatever a right-click lands on.
fn context_target_at(s: &App, x: f32, y: f32) -> (CtxScope, usize) {
    let len = if s.view == View::ThisPc { s.volumes.len() } else { display_len(s) };
    let rects = s.marquee_rects.borrow();
    for (i, r) in rects.iter().take(len).enumerate() {
        if r[2] > r[0] && r[3] > r[1] && x >= r[0] && x <= r[2] && y >= r[1] && y <= r[3] {
            if s.view == View::ThisPc {
                return (CtxScope::Volume, i);
            }
            return (CtxScope::Item, ei_at_row(s, i));
        }
    }
    (CtxScope::Background, 0)
}

/// Select every visible row whose drawn rect the band crosses. The drag point
/// is already relative to the viewport's drawn frame, so adding the viewport
/// origin gives a window point — the recorded row rects are window points too.
/// Subtracting the scroll offset here would lift the band off the cursor.
fn apply_marquee(s: &mut App) {
    let Some(m) = s.marquee.as_ref() else { return };
    let vp = s.viewport_rect.get();
    let [mx0, my0, mx1, my1] = [
        vp[0] + m.x0.min(m.x1),
        vp[1] + m.y0.min(m.y1),
        vp[0] + m.x0.max(m.x1),
        vp[1] + m.y0.max(m.y1),
    ];
    let base = m.base.clone();
    let len = display_len(s);
    let rects = s.marquee_rects.borrow();
    let mut sel = base;
    for (row, r) in rects.iter().take(len).enumerate() {
        if r[2] >= mx0 && r[0] <= mx1 && r[3] >= my0 && r[1] <= my1 {
            let ei = ei_at_row(s, row);
            if !sel.contains(&ei) {
                sel.push(ei);
            }
        }
    }
    drop(rects);
    s.selected = sel;
    update_selection_detail(s);
}

/// Which way the band should push the viewport: -1 up, 1 down, 0 none. The
/// pointer's window y is compared with the viewport's edges.
fn marquee_auto_scroll(s: &App, d: &rune::Drag) -> i8 {
    let vp = s.viewport_rect.get();
    if vp[3] <= 0.0 {
        return 0;
    }
    let wy = vp[1] + d.y;
    let edge = 48.0;
    if wy < vp[1] + edge {
        -1
    } else if wy > vp[1] + vp[3] - edge {
        1
    } else {
        0
    }
}

/// Drive the rubber-band selection from a drag on the list's background. A
/// press that lands on an item is left to the item, so the drag only ever
/// starts on empty space; the band selects every item whose rect it crosses.
fn marquee_drag(s: &mut App, d: &mut rune::Drag, tx: &mut Tx) {
    match d.phase {
        Phase::Down => {
            let additive = tx.mods().cmd || tx.mods().ctrl;
            let base = if additive { s.selected.clone() } else { Vec::new() };
            if !additive {
                clear_selection(s);
            }
            s.marquee = Some(Marquee { x0: d.x, y0: d.y, x1: d.x, y1: d.y, base, auto_scroll: 0 });
            apply_marquee(s);
        }
        Phase::Move => {
            let auto = marquee_auto_scroll(s, d);
            if let Some(m) = s.marquee.as_mut() {
                m.x1 = d.x;
                m.y1 = d.y;
                m.auto_scroll = auto;
            }
            apply_marquee(s);
        }
        Phase::Up => {
            s.marquee = None;
        }
    }
}

/// The volume a path lives on, longest mounted prefix first, so a drag between
/// two folders on one disk moves and a drag to another disk copies.
fn volume_of(s: &App, path: &Path) -> String {
    let mut best = String::new();
    #[cfg(windows)]
    let path_cmp = PathBuf::from(path.to_string_lossy().to_ascii_lowercase());
    #[cfg(not(windows))]
    let path_cmp = path;
    for v in &s.volumes {
        let vp = v.path.to_string_lossy();
        #[cfg(windows)]
        let matches = path_cmp.starts_with(Path::new(&vp.to_ascii_lowercase()));
        #[cfg(not(windows))]
        let matches = path_cmp.starts_with(&v.path);
        if matches && vp.len() > best.len() {
            best = vp.into_owned();
        }
    }
    if best.is_empty() {
        best = path
            .components()
            .next()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .unwrap_or_default();
    }
    if cfg!(windows) { best.to_ascii_lowercase() } else { best }
}

fn same_volume(s: &App, paths: &[String], target: &Path) -> bool {
    paths
        .iter()
        .all(|p| volume_of(s, Path::new(p)) == volume_of(s, target))
}

fn tab_drop_path(s: &App, index: usize) -> Option<PathBuf> {
    let (view, root) = if index == s.active_tab {
        (s.view, s.root.as_path())
    } else {
        let tab = s.tabs.get(index)?;
        (tab.view, tab.root.as_path())
    };
    (matches!(view, View::Files | View::Remote) && !root.as_os_str().is_empty()).then(|| root.to_path_buf())
}

fn drop_target_path(s: &App, target: Option<&DropTarget>) -> Option<PathBuf> {
    match target {
        Some(DropTarget::Folder(p)) => Some(p.clone()),
        Some(DropTarget::Tab(i)) => tab_drop_path(s, *i),
        Some(DropTarget::Background) => {
            (matches!(s.view, View::Files | View::Gallery | View::Remote) && !s.root.as_os_str().is_empty())
                .then(|| s.root.clone())
        }
        None => None,
    }
}

/// The old app's rule, kept: one volume moves, across volumes copies, and
/// Shift inverts whichever the volumes decided.
fn drop_mode(s: &App, paths: &[String], target: Option<&DropTarget>, shift: bool) -> fileops::Mode {
    let base = match drop_target_path(s, target) {
        Some(tp) if cloudui::same_drive(paths, &tp).unwrap_or_else(|| same_volume(s, paths, &tp)) => fileops::Mode::Cut,
        Some(_) => fileops::Mode::Copy,
        None => fileops::Mode::Cut,
    };
    if !shift {
        return base;
    }
    match base {
        fileops::Mode::Cut => fileops::Mode::Copy,
        fileops::Mode::Copy => fileops::Mode::Cut,
    }
}

fn entry_drop_target(s: &App, i: usize) -> Option<(String, Option<DropTarget>)> {
    if i >= display_len(s) || !matches!(s.view, View::Files | View::Gallery | View::Remote) {
        return None;
    }
    let (_, e) = display_entry(s, i);
    if !e.is_dir {
        return Some((String::new(), None));
    }
    Some((format!("row:{}", e.path), Some(DropTarget::Folder(PathBuf::from(&e.path)))))
}

/// Read a drop target out of an element key path: the deepest keyed segment
/// that names a place a drag can land.
fn parse_drop_target(s: &App, path: &str) -> (String, Option<DropTarget>) {
    // Virtual rows are keyed by entry path (the virtualiser owns the root key),
    // so the row segment is the path itself, up to the first indexed child.
    if let Some((_, rest)) = path.split_once("/rows/") {
        let entry_path = rest.split("/#").next().unwrap_or(rest);
        let found = if s.searching {
            s.search_hits.iter().find(|h| h.entry.path == entry_path).map(|h| &h.entry)
        } else {
            s.entries.iter().find(|e| e.path == entry_path)
        };
        if let Some(e) = found {
            if matches!(s.view, View::Files | View::Gallery | View::Remote) && e.is_dir {
                return (format!("row:{}", e.path), Some(DropTarget::Folder(PathBuf::from(&e.path))));
            }
            return (String::new(), None);
        }
    }
    for seg in path.rsplit('/') {
        if let Some(n) = seg.strip_prefix("row-")
            .or_else(|| seg.strip_prefix("litem-"))
            .or_else(|| seg.strip_prefix("tile-"))
            .or_else(|| seg.strip_prefix("tileitem-"))
        {
            if let Some(res) = n.parse::<usize>().ok().and_then(|i| entry_drop_target(s, i)) {
                return res;
            }
            continue;
        }
        let target = if let Some(n) = seg.strip_prefix("crumb-") {
            n.parse::<usize>()
                .ok()
                .and_then(|i| crumb_segments(s).get(i).map(|(_, p)| p.clone()))
                .filter(|p| !p.as_os_str().is_empty())
                .map(DropTarget::Folder)
        } else if let Some(n) = seg.strip_prefix("tab-close-") {
            n.parse::<usize>()
                .ok()
                .filter(|&i| tab_drop_path(s, i).is_some())
                .map(DropTarget::Tab)
        } else if let Some(n) = seg.strip_prefix("tab-") {
            n.parse::<usize>()
                .ok()
                .filter(|&i| tab_drop_path(s, i).is_some())
                .map(DropTarget::Tab)
        } else if let Some(n) = seg.strip_prefix("rail-") {
            n.parse::<usize>().ok().and_then(place_path).map(DropTarget::Folder)
        } else if let Some(n) = seg.strip_prefix("pinned-") {
            n.parse::<usize>()
                .ok()
                .and_then(|i| s.pinned.get(i).cloned())
                .map(|p| DropTarget::Folder(PathBuf::from(p)))
        } else if let Some(n) = seg.strip_prefix("list-") {
            n.parse::<usize>()
                .ok()
                .and_then(|i| s.favorites.get(i).cloned())
                .map(|p| DropTarget::Folder(PathBuf::from(p)))
        } else if let Some(n) = seg.strip_prefix("drop-place-") {
            n.parse::<usize>().ok().and_then(place_path).map(DropTarget::Folder)
        } else if let Some(n) = seg.strip_prefix("drop-fav-") {
            n.parse::<usize>()
                .ok()
                .and_then(|i| s.favorites.get(i).cloned())
                .map(|p| DropTarget::Folder(PathBuf::from(p)))
        } else if let Some(n) = seg.strip_prefix("drop-vol-") {
            n.parse::<usize>()
                .ok()
                .and_then(|i| s.volumes.get(i).map(|v| PathBuf::from(&v.path)))
                .map(DropTarget::Folder)
        } else {
            continue;
        };
        if target.is_none() {
            return (String::new(), None);
        }
        return (seg.to_string(), target);
    }
    (String::new(), None)
}

/// Whether the element under a drag's pointer is its current target.
fn drop_hot(s: &App, key: &str) -> bool {
    s.drag.as_ref().is_some_and(|d| d.target_key == key) || s.os_hover.as_deref() == Some(key)
}

/// The gesture on a row: past the threshold it becomes a file drag carrying
/// the selection, hit-testing every frame against the places a drop can land.
fn row_drag(s: &mut App, rect_i: usize, ei: usize, d: &mut rune::Drag, tx: &mut Tx) {
    match d.phase {
        Phase::Down => {
            let rects = s.marquee_rects.borrow();
            if let Some(r) = rects.get(rect_i) {
                s.drag_press = Some((r[0] + d.x, r[1] + d.y));
            }
        }
        Phase::Move => {
            let Some(press) = s.drag_press else { return };
            // A move with no travel carries no new aim (hosts synthesize one
            // at the press point on release); keep the last real target.
            if d.dx == 0.0 && d.dy == 0.0 {
                return;
            }
            if s.drag.is_none() {
                if d.dx * d.dx + d.dy * d.dy < 16.0 {
                    return;
                }
                let paths = if s.selected.contains(&ei) {
                    selected_paths(s)
                        .iter()
                        .map(|p| p.to_string_lossy().into_owned())
                        .collect()
                } else {
                    let valid = if s.searching {
                        ei < s.search_hits.len()
                    } else {
                        ei < s.entries.len()
                    };
                    if !valid {
                        return;
                    }
                    vec![entry_by_index(s, ei).path.clone()]
                };
                if paths.is_empty() {
                    return;
                }
                // macOS runs the session through the OS (os_drag_source).
                if cfg!(target_os = "macos") {
                    return;
                }
                refresh_volumes(s);
                s.marquee = None;
                s.drag = Some(DragState {
                    paths,
                    at: (press.0 + d.dx, press.1 + d.dy),
                    shift: tx.mods().shift,
                    target: None,
                    target_key: String::new(),
                    mode: fileops::Mode::Cut,
                });
            }
            let at = (press.0 + d.dx, press.1 + d.dy);
            let shift = tx.mods().shift;
            if let Some(dr) = &mut s.drag {
                dr.at = at;
                dr.shift = shift;
            }
            // Leaving the window hands the same gesture to the OS, so it can
            // finish in a browser or another app without a second drag.
            #[cfg(target_os = "windows")]
            if let Some(dr) = &s.drag
                && !dr.paths.iter().any(|p| cloud::is_cloud(p))
            {
                let w = s.rect_window.get();
                if at.0 < w[0] || at.0 > w[0] + w[2] || at.1 < w[1] || at.1 > w[1] + w[3] {
                    let paths: Vec<PathBuf> = dr.paths.iter().map(PathBuf::from).collect();
                    s.drag = None;
                    s.drag_press = None;
                    // Remember what is being dragged so a drop back on our own
                    // window follows the same volume rule as an internal drag.
                    s.os_drag = Some(paths.iter().map(|p| p.to_string_lossy().into_owned()).collect());
                    // Hand over on the next frame, so this one paints without
                    // the ghost before the OS takes the pointer over.
                    s.pending_os_drag = Some((paths, drag_preview(s, ei)));
                    return;
                }
            }
            #[cfg(target_os = "linux")]
            if let Some(dr) = &s.drag {
                let w = s.rect_window.get();
                if at.0 < w[0] || at.0 > w[0] + w[2] || at.1 < w[1] || at.1 > w[1] + w[3] {
                    let paths: Vec<PathBuf> = dr.paths.iter().map(PathBuf::from).collect();
                    s.drag = None;
                    s.drag_press = None;
                    s.os_drag = Some(paths.iter().map(|p| p.to_string_lossy().into_owned()).collect());
                    osdrag::set_sender(s.osdrop_tx.clone());
                    osdrag::linux::start_drag_out(&paths);
                    return;
                }
            }
            tx.element_at(at.0, at.1, move |s: &mut App, picked, _tx: &mut Tx| {
                let picked_path = picked.as_ref().map(|p| p.path().to_string());
                let (key, mut target) = picked_path
                    .as_deref()
                    .map(|p| parse_drop_target(s, p))
                    .unwrap_or_default();
                // Anywhere in the list that is not a folder row — a file row,
                // the header, the empty space below the rows — means the
                // folder on screen, as a drop on Explorer's background does.
                if target.is_none()
                    && matches!(s.view, View::Files | View::Gallery | View::Remote)
                    && picked_path
                        .as_deref()
                        .is_some_and(|p| p.contains("list-area") || p.contains("/rows"))
                {
                    target = Some(DropTarget::Background);
                }
                let paths = s.drag.as_ref().map(|d| d.paths.clone()).unwrap_or_default();
                let mode = drop_mode(s, &paths, target.as_ref(), shift);
                if let Some(dr) = &mut s.drag {
                    dr.target_key = key;
                    dr.target = target;
                    dr.mode = mode;
                }
            });
        }
        Phase::Up => {
            s.drag_press = None;
            if d.cancelled() {
                s.drag = None;
                return;
            }
            finish_drag(s);
        }
    }
}

/// Let go: copy or move onto the target. A tab target takes the items into its
/// folder and brings that tab forward; the background of the folder the items
/// already live in is a no-op, as in Explorer.
fn finish_drag(s: &mut App) {
    let Some(dr) = s.drag.take() else { return };
    let Some(target) = dr.target else { return };
    let tab = match &target {
        DropTarget::Tab(i) => Some(*i),
        _ => None,
    };
    let Some(target_path) = drop_target_path(s, Some(&target)) else { return };
    let sources: Vec<PathBuf> = dr.paths.iter().map(PathBuf::from).collect();
    if dr.mode == fileops::Mode::Cut
        && sources
            .iter()
            .all(|p| p.parent().is_some_and(|par| same_folder(par, &target_path)))
    {
        return;
    }
    paste_into(s, sources, dr.mode, target_path);
    if let Some(i) = tab
        && i != s.active_tab
    {
        switch_tab(s, i);
    }
}

/// The ghost that follows the pointer — the dragged items' own icons and the
/// first name — with the badge saying what the drop would do, and how many.
fn drag_overlay(s: &App, p: Paint) -> El {
    let Some(dr) = &s.drag else { return el().key("drag-none") };
    let cut = dr.mode == fileops::Mode::Cut;
    let label = format!(
        "{} {} item{}",
        if cut { "Move" } else { "Copy" },
        dr.paths.len(),
        if dr.paths.len() == 1 { "" } else { "s" }
    );
    let ghost = dr.paths.iter().take(3).enumerate().map(|(i, path)| {
        let icon = s
            .entries
            .iter()
            .find(|e| &e.path == path)
            .map(|e| entry_icon(s, e, p, 32.0))
            .unwrap_or_else(|| el().size(32.0, 32.0));
        el().absolute(i as f32 * 6.0, i as f32 * 4.0).opacity(0.75).child(icon)
    });
    let name = dr
        .paths
        .first()
        .and_then(|p| Path::new(p).file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    el().key("drag-badge")
        .absolute(dr.at.0 + 8.0, dr.at.1 + 8.0)
        .child(
            el().size(44.0, 40.0).children(ghost),
        )
        .child(
            el().absolute(0.0, 42.0).w(180.0).opacity(0.85).child(
                text(name.as_str()).font(CAPTION).color(p.text).truncate(),
            ),
        )
        .child(
            el().absolute(36.0, 12.0).child(
                row()
                    .h(24.0)
                    .px(8.0)
                    .gap(6.0)
                    .radius(4.0)
                    .fill(p.field)
                    .border(p.hair, p.field_line)
                    .items_center()
                    .child(ico(p, if cut { Ico::Forward } else { Ico::Copy }, 12.0, p.secondary))
                    .child(text(label.as_str()).font(CAPTION).color(p.text)),
            ),
        )
}

/// The blue rubber-band rectangle. The drag is recorded relative to the
/// viewport's drawn frame, which is the same origin this overlay is placed in,
/// so no scroll conversion is needed.
fn marquee_overlay(s: &App, p: Paint) -> El {
    let Some(m) = &s.marquee else { return el().key("marquee-none") };
    let x = m.x0.min(m.x1);
    let y = m.y0.min(m.y1);
    let w = (m.x0 - m.x1).abs().max(1.0);
    let h = (m.y0 - m.y1).abs().max(1.0);
    el().key("marquee")
        .absolute(x, y)
        .w(w)
        .h(h)
        .fill(p.accent.alpha(0.18))
        .border(1.0, p.accent.alpha(0.9))
}

// ---------------------------------------------------------- file operations ----

fn selected_paths(s: &App) -> Vec<PathBuf> {
    let len = if s.searching { s.search_hits.len() } else { s.entries.len() };
    s.selected
        .iter()
        .filter(|&&i| i < len)
        .map(|&i| PathBuf::from(&entry_by_index(s, i).path))
        .collect()
}

/// Whether an item is on the clipboard as a cut, so the list can ghost it. A
/// copy replaces the clipboard, which clears the cut mark automatically.
fn is_cut(s: &App, path: &str) -> bool {
    match &s.clipboard {
        Some((paths, fileops::Mode::Cut)) => paths.iter().any(|p| p.as_path() == Path::new(path)),
        _ => false,
    }
}

// --------------------------------------------------------------- search ----

/// How many rows the list shows: search results while searching, else the folder.
fn display_len(s: &App) -> usize {
    if s.searching {
        s.search_hits.len()
    } else {
        s.visible.len()
    }
}

/// The entry a row renders, and its selection index, in either display mode.
fn display_entry(s: &App, i: usize) -> (usize, &crate::Entry) {
    if s.searching {
        (i, &s.search_hits[i].entry)
    } else {
        let ei = s.visible.get(i).copied().unwrap_or(i);
        (ei, &s.entries[ei])
    }
}

fn entry_by_index(s: &App, ei: usize) -> &crate::Entry {
    if s.searching {
        &s.search_hits[ei].entry
    } else {
        &s.entries[ei]
    }
}

/// The name as shown: the extension is dropped for files when the toggle is off.
/// Folders and dotfiles (`.gitignore`) keep their whole name.
fn display_name(s: &App, e: &crate::Entry) -> String {
    if !s.show_extensions && !e.is_dir {
        if let Some(pos) = e.name.rfind('.') {
            if pos > 0 {
                return e.name[..pos].to_string();
            }
        }
    }
    e.name.clone()
}

/// The entry name as text, with the matched characters highlighted while searching.
fn name_text(s: &App, e: &crate::Entry, ei: usize, font: TextStyle, color: Color, p: Paint) -> El {
    let name = display_name(s, e);
    let t = text(name.as_str()).font(font).color(color);
    if s.searching {
        if let Some(hit) = s.search_hits.get(ei) {
            // Match offsets index the full name; the shown name is a prefix of it
            // when the extension is hidden, so keep only offsets still in view.
            let shown = name.chars().count();
            let indices: Vec<u32> = hit.indices.iter().copied().filter(|&i| (i as usize) < shown).collect();
            let spans = highlight_spans(&name, &indices, p.accent.alpha(0.35));
            if !spans.is_empty() {
                return t.spans(spans);
            }
        }
    } else if let Some(range) = name_match(&name, &quick_filter_needle(s)) {
        let indices: Vec<u32> = range.map(|i| i as u32).collect();
        let spans = highlight_spans(&name, &indices, p.accent.alpha(0.35));
        if !spans.is_empty() {
            return t.spans(spans);
        }
    }
    t
}

/// Turn match character offsets into byte-range background spans, grouping
/// consecutive characters into one run.
fn highlight_spans(name: &str, indices: &[u32], color: Color) -> Vec<Span> {
    let mut boundaries: Vec<usize> = name.char_indices().map(|(b, _)| b).collect();
    boundaries.push(name.len());
    let mut spans = Vec::new();
    let mut i = 0;
    while i < indices.len() {
        let start = indices[i] as usize;
        let mut end = start + 1;
        while i + 1 < indices.len() && indices[i + 1] as usize == end {
            end += 1;
            i += 1;
        }
        if end < boundaries.len() {
            spans.push(Span::new(boundaries[start], boundaries[end]).bg(color, 1.0));
        }
        i += 1;
    }
    spans
}

/// Launch the search worker for a query, cancelling any walk already running.
fn start_search(s: &mut App, query: String) {
    use std::sync::atomic::Ordering;
    if let Some(c) = &s.search_cancel {
        c.store(true, Ordering::Relaxed);
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let worker_cancel = cancel.clone();
    let req = search::Request {
        path: s.root.to_string_lossy().into_owned(),
        local: s.entries.clone(),
        query: query.clone(),
        recursive: s.view != View::Remote,
        show_hidden: s.show_hidden,
        show_protected: s.show_protected,
        // A walk from earlier in this search session answers without disk reads.
        cache: s.search_cache.clone(),
    };
    s.search_rx = Some(rx);
    s.search_cancel = Some(cancel);
    s.search_query = query;
    // The search box takes over: its results replace the folder the bar was narrowing.
    s.quick_filter.clear();
    s.searching = true;
    s.search_busy = true;
    s.search_matched = 0;
    s.search_scanned = 0;
    s.search_elapsed = 0;
    s.search_truncated = false;
    clear_selection(s);
    s.marquee_rects.borrow_mut().clear();
    std::thread::spawn(move || {
        search::search(&req, &worker_cancel, |ev| tx.send(ev).is_ok());
    });
}

/// Drain the search worker's events into the result list; true to redraw.
fn drain_search(s: &mut App) -> bool {
    let mut changed = false;
    let mut done = false;
    let mut sort_needed = false;
    let mut reset_sel = false;
    if let Some(rx) = &s.search_rx {
        while let Ok(ev) = rx.try_recv() {
            match ev {
                search::Event::Local { items, matched, elapsed_ms } => {
                    s.search_hits = items;
                    s.search_matched = matched;
                    s.search_elapsed = elapsed_ms;
                    s.searching = true;
                    reset_sel = true;
                    changed = true;
                }
                search::Event::Batch { items, scanned } => {
                    s.search_hits.extend(items);
                    s.search_scanned = scanned;
                    sort_needed = true;
                    changed = true;
                }
                search::Event::Index(cache) => {
                    // Keep it for the rest of this search session: the next
                    // keystroke is answered from memory.
                    s.search_cache = Some(cache);
                }
                search::Event::Done { matched, scanned, elapsed_ms, truncated } => {
                    s.search_matched = matched;
                    s.search_scanned = scanned;
                    s.search_elapsed = elapsed_ms;
                    s.search_truncated = truncated;
                    s.search_busy = false;
                    done = true;
                    changed = true;
                }
            }
        }
    }
    if reset_sel && !done {
        clear_selection(s);
        s.marquee_rects.borrow_mut().clear();
    }
    if sort_needed || done {
        let path_of = |i: usize| s.search_hits.get(i).map(|h| h.entry.path.clone());
        let sel_paths: Vec<String> = s.selected.iter().filter_map(|&i| path_of(i)).collect();
        let foc_path = s.focused.and_then(path_of);
        let anc_path = s.anchor.and_then(path_of);
        // Settle the streamed results into one ranked list: best score first
        // regardless of item type, then shorter name, then alphabetical.
        s.search_hits.sort_by(|a, b| {
            b.score.cmp(&a.score)
                .then_with(|| a.entry.name.len().cmp(&b.entry.name.len()))
                .then_with(|| a.entry.name.to_lowercase().cmp(&b.entry.name.to_lowercase()))
        });
        let index_of = |p: &str| s.search_hits.iter().position(|h| h.entry.path == p);
        s.selected = sel_paths.iter().filter_map(|p| index_of(p)).collect();
        s.focused = foc_path.as_deref().and_then(index_of);
        s.anchor = anc_path.as_deref().and_then(index_of);
        if done {
            update_selection_detail(s);
            s.marquee_rects.borrow_mut().clear();
            s.search_rx = None;
            s.search_cancel = None;
        }
    }
    changed
}

/// Navigate to `folder` from search results and highlight `target_path`.
fn open_file_location(s: &mut App, folder: &Path, target_path: &str) {
    s.search_edit.clear();
    clear_search(s);
    if s.view == View::Files && folder == s.root {
        if let Some(ei) = s.entries.iter().position(|e| e.path == target_path) {
            select_entry(s, ei);
            s.reveal = Some(ei);
            s.reveal_at = Some(std::time::Instant::now());
        }
        return;
    }
    s.pending_reveal_path = Some(target_path.to_string());
    go(s, folder.to_path_buf());
}

/// Stop searching and return to the folder listing.
fn clear_search(s: &mut App) {
    if let Some(c) = &s.search_cancel {
        c.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    s.search_rx = None;
    s.search_cancel = None;
    s.searching = false;
    s.search_hits.clear();
    s.search_query.clear();
    s.search_busy = false;
    s.search_pending = None;
    // The names describe the folder that was being searched; they do not outlive
    // the search box, so nothing can be answered from a stale index.
    s.search_cache = None;
    s.marquee_rects.borrow_mut().clear();
    clear_selection(s);
}

// ---------------------------------------------------------- quick filter ----

/// Whether the type-to-filter bar is up: letters typed into a folder's list
/// narrow it by name. Only a folder has it; search results and the other pages
/// keep jumping to a name instead.
fn quick_filter_active(s: &App) -> bool {
    !s.quick_filter.is_empty() && matches!(s.view, View::Files | View::Remote) && !s.searching
}

/// The filter folded to lower case one character at a time, the way
/// `name_match` folds the names, or empty when no filter applies.
fn quick_filter_needle(s: &App) -> String {
    if quick_filter_active(s) {
        s.quick_filter.chars().map(fold_char).collect()
    } else {
        String::new()
    }
}

fn fold_char(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// The character offsets of the first place `needle` (already folded) appears
/// in `name`, ignoring case. One fold per character keeps the offsets lined up
/// with the name, which a whole-string `to_lowercase` does not for every script.
fn name_match(name: &str, needle: &str) -> Option<std::ops::Range<usize>> {
    let needle: Vec<char> = needle.chars().collect();
    if needle.is_empty() {
        return None;
    }
    let hay: Vec<char> = name.chars().map(fold_char).collect();
    hay.windows(needle.len())
        .position(|w| w == needle.as_slice())
        .map(|start| start..start + needle.len())
}

/// Set what the bar holds and put the selection on the first match, so Enter
/// opens it. A selection the filter hides is dropped rather than left to be
/// deleted or copied unseen.
fn set_quick_filter(s: &mut App, text: String, tx: &mut Tx) {
    s.quick_filter = text;
    s.quick_filter_all = false;
    refresh_visible(s);
    match s.visible.first().copied() {
        Some(ei) => {
            select_entry(s, ei);
            tx.scroll_into_view(row_key(s, 0));
        }
        None => clear_selection(s),
    }
}

/// Close the bar and show the whole folder again. The item it led to stays
/// selected and is scrolled to, so it can be seen among its neighbours.
fn close_quick_filter(s: &mut App, tx: &mut Tx) {
    end_quick_filter(s);
    if let Some(row) = s.focused.and_then(|ei| row_of(s, ei)) {
        tx.scroll_into_view(row_key(s, row));
    }
}

/// Drop the filter without moving anything, as leaving the folder does.
fn end_quick_filter(s: &mut App) {
    s.quick_filter_all = false;
    if s.quick_filter.is_empty() {
        return;
    }
    s.quick_filter.clear();
    refresh_visible(s);
}

/// How long after Backspace empties the filter bar a further Backspace is held
/// back from going up a level: longer than a key's repeat delay and the gap
/// between hurried presses.
const QUICK_FILTER_BACKSPACE_HOLD: std::time::Duration = std::time::Duration::from_millis(700);

/// Text that is typed rather than a shortcut: no Ctrl or Cmd, and off macOS no
/// Alt alone. Ctrl+Alt together is AltGr on Windows and Linux, which types.
fn typed_text(ev: &KeyEvent) -> Option<&str> {
    let Key::Text(text) = &ev.key else { return None };
    let m = ev.mods;
    let chord = if cfg!(target_os = "macos") { m.cmd || m.ctrl } else { (m.cmd || m.ctrl) ^ m.alt };
    (!chord && !text.is_empty() && !text.chars().any(char::is_control)).then_some(text.as_str())
}

/// The floating bar over a folder's list that shows what has been typed into it.
fn quick_filter_bar(s: &App, p: Paint) -> El {
    if !quick_filter_active(s) {
        return el().key("quick-filter-none");
    }
    let shown = s.visible.len();
    let count = match shown {
        0 => "No matches".to_string(),
        1 => "1 match".to_string(),
        n => format!("{n} matches"),
    };
    let keycap = row()
        .key("quick-filter-close")
        .h(22.0)
        .px(7.0)
        .radius(4.0)
        .items_center()
        .border(p.hair, p.line)
        .hover(p.hover)
        .cursor(Cursor::Pointer)
        .on_press(|s: &mut App| end_quick_filter(s))
        .child(text("Esc").font(CAPTION).color(p.secondary));
    let typed = row()
        .grow(1.0)
        .min_w(0.0)
        .items_center()
        .gap(1.0)
        .child({
            let t = text(s.quick_filter.as_str()).font(UI_TEXT).color(p.text).truncate();
            // Ctrl+A shows the text selected, as a field does, so the next key
            // visibly replaces it.
            if s.quick_filter_all {
                t.spans(vec![Span::new(0, s.quick_filter.len()).bg(p.accent.alpha(0.35), 1.0)])
            } else {
                t
            }
        })
        // A caret, so the bar reads as the place the typing goes.
        .child(if s.quick_filter_all {
            el().key("quick-filter-caret-none")
        } else {
            el().key("quick-filter-caret").w(1.5).h(18.0).radius(1.0).fill(p.accent)
        });
    let pill = style_panel(
        row()
            .key("quick-filter-pill")
            .h(42.0)
            .pl(14.0)
            .pr(8.0)
            .gap(10.0)
            .items_center()
            .min_w(260.0)
            .max_w((content_width(s) - 48.0).clamp(260.0, 560.0)),
        s,
        p,
    )
    .child(ico(p, Ico::Search, 15.0, p.accent))
    .child(typed)
    .child(text(count.as_str()).font(CAPTION).color(if shown == 0 { p.secondary } else { p.tertiary }))
    .child(keycap);
    row()
        .key("quick-filter")
        .pin(Some(0.0), None, Some(0.0), Some(20.0))
        .justify_center()
        .transition(
            Transition::offset(0.0, 14.0)
                .combined(Transition::scale(0.96))
                .combined(Transition::opacity()),
        )
        .child(pill)
}

// ----------------------------------------------------------- auto-update ----

/// Ask the release page whether there is a newer build, off the UI thread.
fn start_update_check(s: &mut App, silent: bool) {
    if s.update_busy {
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    s.update_rx = Some(rx);
    s.update_busy = true;
    s.update_silent = silent;
    if !silent {
        s.notice = "Checking for updates…".into();
    }
    std::thread::spawn(move || {
        let _ = tx.send(UpdateMsg::Checked(updates::check()));
    });
}

/// Download and install the offered build, reporting progress off the UI thread.
fn start_update_install(s: &mut App) {
    let Some(offer) = s.update_offer.clone() else { return };
    if s.update_busy {
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    s.update_rx = Some(rx);
    s.update_busy = true;
    s.update_progress = Some((0, None));
    std::thread::spawn(move || {
        let result = updates::download_and_install(&offer, |ev| match ev {
            updates::UpdateEvent::Progress { downloaded, total } => {
                let _ = tx.send(UpdateMsg::Progress(downloaded, total));
            }
            updates::UpdateEvent::Installing => {
                let _ = tx.send(UpdateMsg::Installing);
            }
        });
        let _ = tx.send(UpdateMsg::Done(result));
    });
}

/// Drain the update worker's messages; true to redraw.
fn drain_update(s: &mut App) -> bool {
    let mut changed = false;
    let mut finished = false;
    // A dialog opened from this drain is applied after it, because the worker's
    // receiver is borrowed for the length of the loop.
    let mut opening: Option<Dialog> = None;
    if let Some(rx) = &s.update_rx {
        while let Ok(msg) = rx.try_recv() {
            match msg {
                UpdateMsg::Checked(result) => {
                    s.update_busy = false;
                    finished = true;
                    match result {
                        Ok(Some(offer)) => {
                            s.update_offer = Some(offer);
                            // A quiet launch check must not interrupt another
                            // dialog (the default-manager offer); a manual check
                            // always shows what it found.
                            if !s.update_silent || s.dialog.is_none() {
                                opening = Some(Dialog::Update);
                            }
                            s.notice.clear();
                        }
                        Ok(None) => {
                            if !s.update_silent {
                                s.notice = format!("You're up to date (version {})", env!("CARGO_PKG_VERSION"));
                            }
                        }
                        Err(e) => {
                            if !s.update_silent {
                                s.notice = e;
                            }
                        }
                    }
                    changed = true;
                }
                UpdateMsg::Progress(downloaded, total) => {
                    s.update_progress = Some((downloaded, total));
                    changed = true;
                }
                UpdateMsg::Installing => {
                    s.update_installing = true;
                    changed = true;
                }
                UpdateMsg::Done(result) => {
                    s.update_busy = false;
                    s.update_installing = false;
                    s.update_progress = None;
                    finished = true;
                    match result {
                        Ok(()) => {
                            s.notice = "Update installed; restart to finish".into();
                            s.dialog = None;
                        }
                        Err(e) => s.notice = e,
                    }
                    changed = true;
                }
            }
        }
    }
    if finished {
        s.update_rx = None;
    }
    if let Some(dialog) = opening {
        open_dialog(s, dialog);
    }
    changed
}

/// Remember something that can be taken back. Doing anything new drops the redo
/// steps, as every editor does: they belong to a branch that no longer exists.
fn record_undo(s: &mut App, action: Undo) {
    s.undo.push(action);
    s.redo.clear();
}

/// Take back the last operation. Ctrl+Z.
fn undo_last(s: &mut App) -> bool {
    let Some(action) = s.undo.pop() else {
        s.notice = "Nothing to undo".into();
        return true;
    };
    let stepped = take_back(&action);
    if let Some(went) = stepped.went {
        s.redo.push(went);
    }
    // Whatever could not be taken back stays where it was, so the next press
    // tries only that and not the part that already went through.
    if let Some(left) = stepped.left {
        s.undo.push(left);
    }
    reload_after_undo(s);
    s.notice = stepped.error.unwrap_or_else(|| "Undone".into());
    true
}

/// Do the last thing taken back again. Ctrl+Y.
fn redo_last(s: &mut App) -> bool {
    let Some(action) = s.redo.pop() else {
        s.notice = "Nothing to redo".into();
        return true;
    };
    let stepped = put_back(&action);
    if let Some(went) = stepped.went {
        s.undo.push(went);
    }
    if let Some(left) = stepped.left {
        s.redo.push(left);
    }
    reload_after_undo(s);
    s.notice = stepped.error.unwrap_or_else(|| "Redone".into());
    true
}

/// Reload the folder on screen, so what was put back or taken away shows.
fn reload_after_undo(s: &mut App) {
    if s.view == View::Files {
        let root = s.root.clone();
        set_location(s, root);
    }
}

/// What one press of undo or redo managed: the part that went through, the part
/// that is left, and the first reason a step stopped. One item that cannot be
/// stepped does not stop the others, and nothing is reported as done that is not.
struct Stepped {
    went: Option<Undo>,
    left: Option<Undo>,
    error: Option<String>,
}

impl Stepped {
    /// The whole operation went through.
    fn whole(action: &Undo) -> Self {
        Stepped { went: Some(action.clone()), left: None, error: None }
    }

    /// Nothing could be done, and the operation is still in effect.
    fn stopped(action: &Undo, error: String) -> Self {
        Stepped { went: None, left: Some(action.clone()), error: Some(error) }
    }

    /// Nothing could be done, and nothing is left to try either.
    fn kept(error: String) -> Self {
        Stepped { went: None, left: None, error: Some(error) }
    }

    /// Step a list of items one at a time, keeping the order and gathering what
    /// could not be stepped once the first refusal is in.
    fn each<T>(
        items: Vec<T>,
        mut step: impl FnMut(&T) -> Result<(), String>,
        rebuild: impl Fn(Vec<T>) -> Undo,
    ) -> Self {
        let mut went = Vec::new();
        let mut rest = Vec::new();
        let mut error = None;
        for item in items {
            if error.is_some() {
                rest.push(item);
                continue;
            }
            match step(&item) {
                Ok(()) => went.push(item),
                Err(e) => {
                    error = Some(e);
                    rest.push(item);
                }
            }
        }
        Stepped {
            went: (!went.is_empty()).then(|| rebuild(went)),
            left: (!rest.is_empty()).then(|| rebuild(rest)),
            error,
        }
    }
}

/// Apply a step to each replacement, keeping the ones that succeeded and the
/// ones that failed so neither set is silently dropped from the undo stack.
fn apply_replaced(
    items: &[fileops::Replaced],
    reverse: bool,
    mut step: impl FnMut(&fileops::Replaced) -> Result<(), String>,
) -> (Vec<fileops::Replaced>, Vec<fileops::Replaced>, Option<String>) {
    let mut error = None;
    let indices: Vec<usize> = if reverse {
        (0..items.len()).rev().collect()
    } else {
        (0..items.len()).collect()
    };
    let mut ok: Vec<usize> = Vec::new();
    let mut failed_idx: Vec<usize> = Vec::new();
    for i in indices {
        match step(&items[i]) {
            Ok(()) => ok.push(i),
            Err(e) => {
                if error.is_none() {
                    error = Some(e);
                }
                failed_idx.push(i);
            }
        }
    }
    // Return results in the original order so a reversed undo does not hand
    // the redo stack a reordered set of backups.
    ok.sort_unstable();
    failed_idx.sort_unstable();
    let done = ok.into_iter().map(|i| items[i].clone()).collect();
    let left = failed_idx.into_iter().map(|i| items[i].clone()).collect();
    (done, left, error)
}

/// Attach the replacement results to the plain-pair part of a stepped action.
fn attach_replaced(action: Option<Undo>, items: &[fileops::Replaced], moved: bool) -> Option<Undo> {
    if items.is_empty() {
        return action;
    }
    match action {
        Some(Undo::Copied { pairs, mut replaced }) => {
            replaced.extend_from_slice(items);
            Some(Undo::Copied { pairs, replaced })
        }
        Some(Undo::Moved { pairs, mut replaced }) => {
            replaced.extend_from_slice(items);
            Some(Undo::Moved { pairs, replaced })
        }
        None if moved => Some(Undo::Moved { pairs: Vec::new(), replaced: items.to_vec() }),
        None => Some(Undo::Copied { pairs: Vec::new(), replaced: items.to_vec() }),
        other => other,
    }
}

/// Undo a Cut+Replace: the moved item is at the destination, so put it back
/// where it was cut from, then restore the bytes the destination had before.
fn undo_cut_replace(r: &fileops::Replaced) -> Result<(), String> {
    if r.target.exists() || fs::symlink_metadata(&r.target).is_ok() {
        fileops::relocate(&r.target, &r.source)?;
    }
    fileops::swap_back(r)
}

/// Redo a Cut+Replace: move the item back to the destination that was replaced.
fn redo_cut_replace(r: &fileops::Replaced) -> Result<(), String> {
    if r.target.exists() || fs::symlink_metadata(&r.target).is_ok() {
        fileops::remove(&r.target)?;
    }
    fileops::relocate(&r.source, &r.target)
}

/// Reverse one operation on disk.
fn take_back(action: &Undo) -> Stepped {
    match action {
        Undo::Rename { from, to } => match fileops::relocate(to, from) {
            Ok(()) => Stepped::whole(action),
            Err(e) => Stepped::stopped(action, format!("Could not put the name back: {e}")),
        },
        // Only a folder still empty is ours to take away. A folder that has
        // collected something since it was made was taken away whole, and with
        // it everything inside: nothing on the undo stack recorded those items.
        Undo::Made { path } => match fs::remove_dir(path) {
            Ok(()) => Stepped::whole(action),
            Err(e) if e.kind() == std::io::ErrorKind::DirectoryNotEmpty => Stepped::kept(format!(
                "{} has things in it now, so it was kept",
                path.display()
            )),
            Err(e) => {
                Stepped::stopped(action, format!("Could not remove the folder again: {e}"))
            }
        },
        // Likewise only a file still empty: anything written into it since was
        // never recorded, and undo must not throw it away.
        Undo::MadeFile { path } => match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_file() && meta.len() == 0 => match fs::remove_file(path) {
                Ok(()) => Stepped::whole(action),
                Err(e) => Stepped::stopped(action, format!("Could not remove the file again: {e}")),
            },
            Ok(_) => Stepped::kept(format!("{} has something in it now, so it was kept", path.display())),
            Err(e) => Stepped::stopped(action, format!("Could not remove the file again: {e}")),
        },
        Undo::Copied { pairs, replaced } => {
            // Pairs whose target was replaced are handled by the backup swap
            // below; removing them here would discard the earlier bytes.
            let targets: Vec<&PathBuf> = replaced.iter().map(|r| &r.target).collect();
            let plain: Vec<(PathBuf, PathBuf)> = pairs
                .iter()
                .filter(|(_, to)| !targets.contains(&to))
                .cloned()
                .collect();
            let mut step = Stepped::each(
                plain,
                |(_, copy)| {
                    fileops::remove(copy).map_err(|e| format!("Could not remove the copy: {e}"))
                },
                |pairs| Undo::Copied { pairs, replaced: Vec::new() },
            );
            // Restore what Replace had set aside, newest first.
            let (done, failed, swap_error) = apply_replaced(replaced, true, fileops::swap_back);
            step.went = attach_replaced(step.went.take(), &done, false);
            step.left = attach_replaced(step.left.take(), &failed, false);
            if step.error.is_none() {
                step.error = swap_error;
            }
            step
        },
        Undo::Moved { pairs, replaced } => {
            let targets: Vec<&PathBuf> = replaced.iter().map(|r| &r.target).collect();
            let plain: Vec<(PathBuf, PathBuf)> = pairs
                .iter()
                .filter(|(_, to)| !targets.contains(&to))
                .cloned()
                .collect();
            let mut step = step_moved(plain, true);
            let (done, failed, swap_error) = apply_replaced(replaced, true, undo_cut_replace);
            step.went = attach_replaced(step.went.take(), &done, true);
            step.left = attach_replaced(step.left.take(), &failed, true);
            if step.error.is_none() {
                step.error = swap_error;
            }
            step
        },
        Undo::Trashed { items } => match fileops::restore_each(items) {
            Ok(_) => Stepped::whole(action),
            Err((left, e)) => {
                // Only the items that actually came back go on the redo stack;
                // re-deleting the ones still in the trash would trash an
                // unrelated file that took their old path in the meantime.
                let restored: Vec<_> = items
                    .iter()
                    .filter(|item| !left.iter().any(|failed| failed.original == item.original && failed.when == item.when))
                    .cloned()
                    .collect();
                Stepped {
                    went: (!restored.is_empty()).then_some(Undo::Trashed { items: restored }),
                    left: (!left.is_empty()).then_some(Undo::Trashed { items: left }),
                    error: Some(format!("Could not take it out of the trash: {e}")),
                }
            }
        },
    }
}

/// Do one reversed operation again.
fn put_back(action: &Undo) -> Stepped {
    match action {
        Undo::Rename { from, to } => match fileops::relocate(from, to) {
            Ok(()) => Stepped::whole(action),
            Err(e) => Stepped::stopped(action, format!("Could not rename it again: {e}")),
        },
        Undo::Made { path } => match fs::create_dir_all(path) {
            Ok(()) => Stepped::whole(action),
            Err(e) => Stepped::stopped(action, format!("Could not make the folder again: {e}")),
        },
        Undo::MadeFile { path } => {
            match fs::OpenOptions::new().write(true).create_new(true).open(path) {
                Ok(_) => Stepped::whole(action),
                Err(e) => Stepped::stopped(action, format!("Could not make the file again: {e}")),
            }
        }
        Undo::Copied { pairs, replaced } => {
            // Recreate the plain copies first, then apply the replacements in
            // their original order: the last replacement of a target is the
            // state the person saw before undo.
            let targets: Vec<&PathBuf> = replaced.iter().map(|r| &r.target).collect();
            let plain: Vec<(PathBuf, PathBuf)> = pairs
                .iter()
                .filter(|(_, to)| !targets.contains(&to))
                .cloned()
                .collect();
            let mut step = match fileops::copy_again_each(&plain) {
                Ok(_) => Stepped {
                    went: (!plain.is_empty()).then(|| Undo::Copied { pairs: plain, replaced: Vec::new() }),
                    left: None,
                    error: None,
                },
                Err((left, e)) => {
                    let went_plain: Vec<(PathBuf, PathBuf)> = plain
                        .into_iter()
                        .filter(|p| !left.contains(p))
                        .collect();
                    Stepped {
                        went: (!went_plain.is_empty()).then(|| Undo::Copied { pairs: went_plain, replaced: Vec::new() }),
                        left: (!left.is_empty()).then(|| Undo::Copied { pairs: left, replaced: Vec::new() }),
                        error: Some(format!("Could not copy it again: {e}")),
                    }
                }
            };
            let (done, failed, swap_error) = apply_replaced(replaced, false, fileops::swap_forward);
            step.went = attach_replaced(step.went.take(), &done, false);
            step.left = attach_replaced(step.left.take(), &failed, false);
            if step.error.is_none() {
                step.error = swap_error;
            }
            step
        },
        Undo::Moved { pairs, replaced } => {
            let targets: Vec<&PathBuf> = replaced.iter().map(|r| &r.target).collect();
            let plain: Vec<(PathBuf, PathBuf)> = pairs
                .iter()
                .filter(|(_, to)| !targets.contains(&to))
                .cloned()
                .collect();
            let mut step = step_moved(plain, false);
            let (done, failed, swap_error) = apply_replaced(replaced, false, redo_cut_replace);
            step.went = attach_replaced(step.went.take(), &done, true);
            step.left = attach_replaced(step.left.take(), &failed, true);
            if step.error.is_none() {
                step.error = swap_error;
            }
            step
        },
        Undo::Trashed { items } => {
            // Deleting again: the originals are what the trash recorded. What
            // answers for this deletion afterwards is the record the new
            // deletion makes, not the old one: the old record names a stay in
            // the trash that has already been taken back, and on Windows an
            // old record stops matching its bin entry soon enough that
            // putting it back would report the item gone.
            let paths: Vec<PathBuf> = items.iter().map(|item| item.original.clone()).collect();
            let cancel = std::sync::atomic::AtomicBool::new(false);
            let deleted = fileops::delete(fileops::DeleteMode::Trash, &paths, &cancel, |_| true);
            if !deleted.trashed.is_empty() {
                // Keep the records the new deletion made: the old ones name a
                // stay in the trash that has already been taken back.
                let done_count = deleted.trashed.len();
                let left = (deleted.error.is_some() && done_count < items.len())
                    .then(|| Undo::Trashed { items: items[done_count..].to_vec() });
                Stepped {
                    went: Some(Undo::Trashed { items: deleted.trashed }),
                    left,
                    error: deleted.error.map(|e| format!("Could not delete it again: {e}")),
                }
            } else {
                match deleted.error {
                    None => Stepped::whole(action),
                    Some(e) => Stepped::stopped(action, format!("Could not delete it again: {e}")),
                }
            }
        }
    }
}

/// Step a list of moved items one at a time, back the way they came or the way
/// they went. Whatever cannot go stays with the direction it still needs.
fn step_moved(pairs: Vec<(PathBuf, PathBuf)>, back: bool) -> Stepped {
    Stepped::each(
        pairs,
        |(from, to)| {
            let (src, dst) = if back { (to, from) } else { (from, to) };
            if let Some(parent) = dst.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let said = if back { "Could not move it back" } else { "Could not move it again" };
            fileops::relocate(src, dst).map_err(|e| format!("{said}: {e}"))
        },
        |pairs| Undo::Moved { pairs, replaced: Vec::new() },
    )
}

fn entries_actionable(s: &App) -> bool {
    match s.view {
        View::Files | View::Gallery => true,
        View::Remote => true,
        View::QuickAccess => s.quick_access_tab == 0,
        View::ThisPc | View::RecycleBin | View::Cloud => false,
    }
}

fn copy_selection(s: &mut App) {
    if !entries_actionable(s) {
        return;
    }
    let paths = selected_paths(s);
    if !paths.is_empty() {
        // A drive item has no file here for another app to paste.
        if !paths.iter().any(|p| cloudui::is_cloud_path(p)) {
            s.os_clipboard = Some(paths.clone());
        }
        s.clipboard = Some((paths, fileops::Mode::Copy));
        s.notice = "Copied to clipboard".into();
    }
}

fn cut_selection(s: &mut App) {
    if !entries_actionable(s) {
        return;
    }
    let paths = selected_paths(s);
    if !paths.is_empty() {
        // A drive item has no file here for another app to paste.
        if !paths.iter().any(|p| cloudui::is_cloud_path(p)) {
            s.os_clipboard = Some(paths.clone());
        }
        s.clipboard = Some((paths, fileops::Mode::Cut));
        s.notice = "Cut to clipboard".into();
    }
}

/// Spawn the worker for a paste, wiring progress into the status bar.
fn start_paste(s: &mut App, mode: fileops::Mode, conflict: fileops::Conflict, sources: Vec<PathBuf>, target: PathBuf) {
    // Only one operation can own the status bar and its undo result at a time.
    // Starting a second one used to drop the first worker's receiver, losing
    // its undo record, and released staged files while it was still reading
    // them.
    if s.op_rx.is_some() || s.cloud.busy {
        s.notice = "Wait for the current operation to finish".into();
        return;
    }
    if std::env::var_os("LYRE_TRACE").is_some() {
        eprintln!("[paste] mode={mode:?} sources={sources:?} target={target:?}");
    }
    use std::sync::atomic::Ordering;
    let total = sources.len();
    let label = if mode == fileops::Mode::Cut { "Moving" } else { "Copying" };
    let (tx, rx) = std::sync::mpsc::channel();
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let worker_cancel = cancel.clone();
    s.op_rx = Some(rx);
    s.op_cancel = Some(cancel);
    s.op_cut_paths = if mode == fileops::Mode::Cut {
        s.clipboard.as_ref().filter(|(_, m)| *m == fileops::Mode::Cut).map(|(p, _)| p.clone())
    } else {
        None
    };
    s.transfer = Some(Transfer::new(label, total));
    std::thread::spawn(move || {
        let progress_tx = tx.clone();
        let emit = |p: fileops::Progress| {
            let _ = progress_tx.send(OpMsg::Progress(p));
            !worker_cancel.load(Ordering::Relaxed)
        };
        let pasted = fileops::paste(mode, conflict, &sources, &target, &worker_cancel, emit);
        let count = pasted.landed.len();
        // What landed is on the disk whatever the paste said next, so it goes on
        // the undo stack even when the paste stopped: a move that broke half way
        // used to leave no record, and the next Ctrl+Z undid the folder's birth
        // instead, taking the moved items away with it.
        let undo = (!pasted.landed.is_empty()).then(|| {
            if mode == fileops::Mode::Cut {
                Undo::Moved { pairs: pasted.landed, replaced: pasted.replaced }
            } else {
                Undo::Copied { pairs: pasted.landed, replaced: pasted.replaced }
            }
        });
        let outcome = match pasted.error {
            None => Ok(count),
            Some(e) if count == 0 => Err(e),
            Some(e) => Err(format!(
                "{} {count} item{}, then stopped: {e}",
                if mode == fileops::Mode::Cut { "Moved" } else { "Copied" },
                if count == 1 { "" } else { "s" }
            )),
        };
        let _ = tx.send(OpMsg::Done { outcome, undo });
    });
}

fn start_delete(s: &mut App, mode: fileops::DeleteMode, paths: Vec<PathBuf>) {
    if paths.iter().any(|p| cloudui::is_cloud_path(p)) {
        return cloudui::start_delete(s, paths);
    }
    if s.op_rx.is_some() || s.cloud.busy {
        s.notice = "Wait for the current operation to finish".into();
        return;
    }
    use std::sync::atomic::Ordering;
    let total = paths.len();
    let (tx, rx) = std::sync::mpsc::channel();
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let worker_cancel = cancel.clone();
    s.op_rx = Some(rx);
    s.op_cancel = Some(cancel);
    s.op_cut_paths = None;
    s.transfer = Some(Transfer::new("Deleting", total));
    std::thread::spawn(move || {
        let progress_tx = tx.clone();
        let emit = |p: fileops::Progress| {
            let _ = progress_tx.send(OpMsg::Progress(p));
            !worker_cancel.load(Ordering::Relaxed)
        };
        let deleted = fileops::delete(mode, &paths, &worker_cancel, emit);
        // A delete to the trash can be taken back; a permanent one cannot, so it
        // records nothing to undo. What went to the trash is recorded even when
        // the delete stopped half way, like a paste, so the part that landed
        // can still be taken back.
        let undo = (!deleted.trashed.is_empty()).then_some(Undo::Trashed { items: deleted.trashed });
        let outcome = match deleted.error {
            None => Ok(deleted.count),
            Some(e) if deleted.count == 0 => Err(e),
            Some(e) => Err(format!(
                "Deleted {} item{}, then stopped: {e}",
                deleted.count,
                if deleted.count == 1 { "" } else { "s" }
            )),
        };
        let _ = tx.send(OpMsg::Done { outcome, undo });
    });
}

/// Delete Recycle Bin items forever on a worker, `None` meaning everything in
/// the bin. This ran on the window thread, so a full bin, or one holding a
/// large folder, froze the window until it was done.
fn start_bin_purge(s: &mut App, items: Option<Vec<fileops::BinItem>>) {
    if s.op_rx.is_some() || s.cloud.busy {
        s.notice = "Wait for the current operation to finish".into();
        return;
    }
    use std::sync::atomic::Ordering;
    let (tx, rx) = std::sync::mpsc::channel();
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let worker_cancel = cancel.clone();
    s.op_rx = Some(rx);
    s.op_cancel = Some(cancel);
    s.op_cut_paths = None;
    s.transfer = Some(Transfer::new("Deleting", items.as_ref().map_or(0, Vec::len)));
    std::thread::spawn(move || {
        let items = items.unwrap_or_else(fileops::bin_list);
        let progress_tx = tx.clone();
        let emit = |p: fileops::Progress| {
            let _ = progress_tx.send(OpMsg::Progress(p));
            !worker_cancel.load(Ordering::Relaxed)
        };
        let purged = fileops::bin_purge(&items, &worker_cancel, emit);
        let outcome = match purged.error {
            None => Ok(purged.count),
            Some(e) => {
                let left = items.len() - purged.count;
                Err(format!(
                    "Deleted {} of {}, {left} could not be deleted: {e}",
                    purged.count,
                    items.len()
                ))
            }
        };
        let _ = tx.send(OpMsg::Done { outcome, undo: None });
    });
}

/// Paste the clipboard into the current folder, asking about conflicts first.
fn begin_paste(s: &mut App) {
    let Some((sources, mode)) = s.clipboard.clone() else {
        s.notice = "Nothing to paste".into();
        return;
    };
    if !matches!(s.view, View::Files | View::Remote) {
        s.notice = "Open a folder to paste into".into();
        return;
    }
    let target = s.root.clone();
    paste_into(s, sources, mode, target);
}

fn same_folder(a: &Path, b: &Path) -> bool {
    if same_path(a, b) {
        return true;
    }
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => same_path(&ca, &cb),
        _ => false,
    }
}

/// Copy or move sources into a target, asking about conflicts. Cutting into
/// the folder an item already lives in is a no-op, not a conflict.
fn paste_into(s: &mut App, sources: Vec<PathBuf>, mode: fileops::Mode, target: PathBuf) {
    if cloudui::involves_cloud(&sources, &target) {
        return cloudui::start_transfer(s, sources, mode == fileops::Mode::Cut, target);
    }
    let sources: Vec<PathBuf> = if mode == fileops::Mode::Cut {
        sources
            .into_iter()
            .filter(|src| !src.parent().is_some_and(|p| same_folder(p, &target)))
            .collect()
    } else {
        sources
    };
    if sources.is_empty() {
        if s.op_rx.is_none() {
            let staged = std::mem::take(&mut s.drop_staged);
            osdrag::release(&staged);
        }
        s.menu = None;
        s.notice = "Those items are already in this folder".into();
        return;
    }
    let conflict_exists = sources.iter().any(|src| {
        src.file_name()
            .map(|n| fs::symlink_metadata(target.join(n)).is_ok())
            .unwrap_or(false)
    });
    s.menu = None;
    if conflict_exists {
        open_dialog(s, Dialog::PasteConflict { mode, sources, target });
    } else {
        start_paste(s, mode, fileops::Conflict::Rename, sources, target);
    }
}

/// Ask before deleting; Shift chooses permanent, otherwise the trash.
fn begin_delete(s: &mut App, permanent: bool) {
    if !entries_actionable(s) {
        return;
    }
    let paths = selected_paths(s);
    if paths.is_empty() {
        return;
    }
    // A drive with a trash of its own keeps what is deleted there; the rest
    // delete for good, and the dialog says so.
    let permanent = if s.view == View::Remote { permanent || !cloudui::delete_recoverable(s, &paths) } else { permanent };
    s.menu = None;
    open_dialog(s, Dialog::Delete { permanent, paths });
}

fn begin_rename(s: &mut App) {
    if !entries_actionable(s) {
        return;
    }
    let len = if s.searching { s.search_hits.len() } else { s.entries.len() };
    let Some(e) = s
        .selected
        .first()
        .filter(|&&i| i < len)
        .map(|&i| entry_by_index(s, i))
    else {
        return;
    };
    let mut edit = TextEdit::new(e.name.clone());
    edit.focused = true;
    edit.anchor = 0;
    edit.focus = if !e.is_dir {
        match e.name.rfind('.') {
            Some(pos) if pos > 0 => e.name[..pos].chars().count(),
            _ => e.name.chars().count(),
        }
    } else {
        e.name.chars().count()
    };
    let path = PathBuf::from(&e.path);
    s.menu = None;
    open_dialog(s, Dialog::Rename { path, edit });
}

fn begin_new_folder(s: &mut App) {
    if !matches!(s.view, View::Files | View::Remote) {
        s.notice = "Open a folder to create one in".into();
        return;
    }
    let mut edit = TextEdit::new("New folder");
    edit.focused = true;
    edit.anchor = 0;
    edit.focus = edit.text.chars().count();
    s.menu = None;
    open_dialog(s, Dialog::NewFolder { parent: s.root.clone(), edit });
}

/// Start a new empty file. The name is selected up to the extension, as
/// Explorer does, so typing replaces the name and keeps the type.
fn begin_new_file(s: &mut App) {
    if s.view == View::Remote {
        s.notice = "New files are made in local folders. Make one there and copy it in.".into();
        return;
    }
    if s.view != View::Files {
        s.notice = "Open a folder to create a file in".into();
        return;
    }
    let mut edit = TextEdit::new("New file.txt");
    edit.focused = true;
    edit.anchor = 0;
    edit.focus = "New file".chars().count();
    s.menu = None;
    open_dialog(s, Dialog::NewFile { parent: s.root.clone(), edit });
}

fn commit_rename(s: &mut App) {
    let Some(Dialog::Rename { path, edit }) = s.dialog.take() else { return };
    let name = edit.text.trim().to_string();
    if name.is_empty() {
        return;
    }
    if cloudui::is_cloud_path(&path) {
        return cloudui::start_rename(s, &path, name);
    }
    match fileops::rename(&path, &name) {
        Ok(target) if target != path => {
            record_undo(s, Undo::Rename { from: path.clone(), to: target.clone() });
            if s.view == View::Files {
                let root = s.root.clone();
                set_location(s, root);
            } else if s.view == View::Gallery {
                refresh_gallery(s);
            } else if s.view == View::QuickAccess {
                let old_str = path.to_string_lossy();
                let new_str = target.to_string_lossy().into_owned();
                for r in &mut s.recent {
                    if *r == old_str {
                        *r = new_str.clone();
                    }
                }
                refresh_recent(s);
            }
        }
        // A rename to the same name changed nothing; recording it would jam
        // the undo stack with a step that always refuses to reverse.
        Ok(_) => {}
        Err(e) => s.notice = e,
    }
}

fn commit_new_folder(s: &mut App) {
    let Some(Dialog::NewFolder { parent, edit }) = s.dialog.take() else { return };
    let name = edit.text.trim().to_string();
    if name.is_empty() {
        return;
    }
    if cloudui::is_cloud_path(&parent) {
        return cloudui::start_new_folder(s, &parent, name);
    }
    match fileops::create_folder(&parent, &name) {
        Ok(path) => {
            record_undo(s, Undo::Made { path });
            if s.view == View::Files {
                let root = s.root.clone();
                set_location(s, root);
            }
        }
        Err(e) => s.notice = e,
    }
}

fn commit_new_file(s: &mut App) {
    let Some(Dialog::NewFile { parent, edit }) = s.dialog.take() else { return };
    let name = edit.text.trim().to_string();
    if name.is_empty() {
        return;
    }
    match fileops::create_file(&parent, &name) {
        Ok(path) => {
            record_undo(s, Undo::MadeFile { path });
            if s.view == View::Files {
                let root = s.root.clone();
                set_location(s, root);
            }
        }
        Err(e) => s.notice = e,
    }
}

fn cancel_op(s: &mut App) {
    if let Some(cancel) = &s.op_cancel {
        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    if let Some(t) = &mut s.transfer {
        t.stopping = true;
    }
}

/// Drain the worker's messages into the status bar; returns true to redraw.
fn drain_op(s: &mut App) -> bool {
    let mut changed = false;
    let mut finished = false;
    // What the operation has to say. It is put on screen only after the reload
    // below, because reloading a folder clears the notice: a failed delete used
    // to be reported into that clearing and say nothing at all.
    let mut outcome: Option<String> = None;
    let mut undo: Option<Undo> = None;
    if let Some(rx) = &s.op_rx {
        while let Ok(msg) = rx.try_recv() {
            match msg {
                OpMsg::Progress(p) => {
                    if let Some(t) = &mut s.transfer {
                        t.name = p.name;
                        t.done = p.done;
                        t.total = p.total;
                        t.done_bytes = p.done_bytes;
                        t.total_bytes = p.total_bytes;
                        let dt = t.last_speed_at.elapsed().as_secs_f64();
                        if dt >= 0.25 {
                            let dbytes = t.done_bytes.saturating_sub(t.last_speed_bytes) as f64;
                            let inst = dbytes / dt;
                            t.speed_bps = if t.speed_bps <= 0.0 {
                                inst
                            } else {
                                t.speed_bps * 0.6 + inst * 0.4
                            };
                            t.last_speed_at = Instant::now();
                            t.last_speed_bytes = t.done_bytes;
                        } else if t.speed_bps <= 0.0 && t.done_bytes > 0 {
                            let total_dt = t.started_at.elapsed().as_secs_f64();
                            if total_dt >= 0.05 {
                                t.speed_bps = t.done_bytes as f64 / total_dt;
                            }
                        }
                    }
                    changed = true;
                }
                OpMsg::Done { outcome: result, undo: action } => {
                    finished = true;
                    undo = action;
                    let label = s.transfer.as_ref().map(|t| t.label).unwrap_or("Done");
                    let past = match label {
                        "Copying" => "Copied",
                        "Moving" => "Moved",
                        "Deleting" => "Deleted",
                        _ => "Finished",
                    };
                    outcome = Some(match result {
                        Ok(n) => format!("{past} {n} item{}", if n == 1 { "" } else { "s" }),
                        Err(e) => e,
                    });
                }
            }
        }
    }
    if finished {
        s.op_rx = None;
        s.op_cancel = None;
        s.transfer = None;
        // A completed or partial cut-move consumes only the paths that actually
        // landed; failed or cancelled items remain on the clipboard. Only the
        // cut paste that actually ran does this — deleting an unrelated item
        // must not drop a different cut waiting to be pasted.
        let cut = s.op_cut_paths.take();
        if cut.is_some()
            && let Some((paths, mode)) = &mut s.clipboard
            && *mode == fileops::Mode::Cut
            && Some(&*paths) == cut.as_ref()
            && let Some(Undo::Moved { pairs, .. }) = &undo
        {
            paths.retain(|p| !pairs.iter().any(|(from, _)| p == from || p.starts_with(from)));
            if paths.is_empty() {
                s.clipboard = None;
            }
        }
        let staged = std::mem::take(&mut s.drop_staged);
        osdrag::release(&staged);
        clear_selection(s);
        if s.view == View::Files {
            let root = s.root.clone();
            set_location(s, root);
        } else if s.view == View::RecycleBin {
            s.bin_cache = None;
            spawn_bin_scan(s);
        }
        if let Some(outcome) = outcome {
            s.notice = outcome;
        }
        if let Some(action) = undo {
            record_undo(s, action);
        }
        changed = true;
    }
    changed
}

/// Open the selected item: a folder navigates, a file launches its default app.
fn open_selected(s: &mut App) {
    let Some(i) = s.focused.or_else(|| s.selected.first().copied()) else { return };
    let valid = if s.searching { i < s.search_hits.len() } else { i < s.entries.len() };
    if !valid {
        return;
    }
    let e = entry_by_index(s, i);
    let path = e.path.clone();
    let is_dir = e.is_dir;
    open_path(s, &path, is_dir);
}

/// Open one path: a folder navigates, a file opens with its default app. A
/// file is remembered in Home's Recent list.
fn open_path(s: &mut App, path: &str, is_dir: bool) {
    if cloud::is_cloud(path) && !is_dir {
        return cloudui::open_file(s, path);
    }
    if is_dir {
        go(s, PathBuf::from(path));
        return;
    }
    // A picker answers with the file instead of opening it.
    if s.pick.is_some() && shortcut::folder_target(path).is_none() {
        return pick_file(s, PathBuf::from(path));
    }
    // A shortcut to a folder opens that folder here. Handing it to the shell
    // asks whichever program opens folders to open it, and that is Lyre, so a
    // second window appeared on the folder instead of this one showing it.
    if let Some(folder) = shortcut::folder_target(path) {
        return go(s, folder);
    }
    record_recent(s, path);
    if let Err(err) = shell::open_default(path) {
        s.notice = err;
    }
}

/// Whether the focused row (or the first selected one) is a folder.
fn focused_is_dir(s: &App) -> bool {
    let Some(i) = s.focused.or_else(|| s.selected.first().copied()) else { return false };
    let len = if s.searching { s.search_hits.len() } else { s.entries.len() };
    i < len && entry_by_index(s, i).is_dir
}

/// The selected entries as (is a folder, path), within the current list.
fn selected_items(s: &App) -> Vec<(bool, PathBuf)> {
    let len = if s.searching { s.search_hits.len() } else { s.entries.len() };
    s.selected
        .iter()
        .copied()
        .filter(|&i| i < len)
        .map(|i| {
            let e = entry_by_index(s, i);
            (e.is_dir, PathBuf::from(&e.path))
        })
        .collect()
}

/// A picker lists only what the app can take: folders, and the files of the
/// type showing.
fn pick_shows(s: &App, e: &Entry) -> bool {
    match (&s.pick, picker::request()) {
        (Some(pick), Some(request)) => picker::shows(request, pick.filter, &e.name, e.is_dir),
        _ => true,
    }
}

/// The folder a typed name is relative to: the one on screen, when it is one.
fn pick_folder(s: &App) -> Option<PathBuf> {
    matches!(s.view, View::Files | View::Gallery).then(|| s.root.clone())
}

/// A file opened (double-click, Enter) while picking: that file is the answer,
/// after the same checks as the OK button.
fn pick_file(s: &mut App, path: PathBuf) {
    let Some(pick) = s.pick.as_mut() else { return };
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    pick.name = TextEdit::new(name.clone());
    pick.from_selection = Some((name, vec![path]));
    pick_submit(s);
}

/// The selection writes the file name box, as Explorer's dialog does: every
/// selected file in an Open dialog that takes several, else the first.
fn pick_sync_name(s: &mut App) {
    let Some(request) = picker::request() else { return };
    if request.mode == picker::Mode::Folder {
        return;
    }
    let mut files: Vec<PathBuf> = selected_items(s).into_iter().filter(|(is_dir, _)| !is_dir).map(|(_, path)| path).collect();
    if files.is_empty() {
        return;
    }
    if request.mode == picker::Mode::Save || !request.multi {
        files.truncate(1);
    }
    let names: Vec<String> = files.iter().map(|path| path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()).collect();
    let text = picker::join_names(&names);
    let Some(pick) = s.pick.as_mut() else { return };
    let focused = pick.name.focused;
    pick.name = TextEdit::new(text.clone());
    pick.name.focused = focused;
    pick.from_selection = Some((text, files));
    pick.confirm = None;
}

/// OK: answer the app with what the box and the selection name, or go into a
/// folder that was typed or selected.
fn pick_submit(s: &mut App) {
    let (Some(request), Some(pick)) = (picker::request(), s.pick.as_ref()) else { return };
    let filter = pick.filter;
    let text = pick.name.text.trim().to_string();
    let from_selection = pick.from_selection.clone().filter(|(written, _)| *written == text).map(|(_, paths)| paths);
    let confirm = pick.confirm.clone();
    let folder = pick_folder(s);
    let selected = selected_items(s);
    let typed: Vec<PathBuf> = from_selection.unwrap_or_else(|| {
        picker::split_names(&text)
            .iter()
            .filter_map(|name| match &folder {
                Some(folder) => Some(picker::resolve(folder, name)),
                None => Some(PathBuf::from(name)).filter(|path| path.is_absolute()),
            })
            .collect()
    });
    let enter = |s: &mut App, dir: PathBuf| {
        if let Some(pick) = s.pick.as_mut() {
            pick.name = TextEdit::new(String::new());
            pick.from_selection = None;
            pick.confirm = None;
        }
        go(s, dir);
    };
    match request.mode {
        picker::Mode::Folder => {
            let chosen = match selected.as_slice() {
                [(true, dir)] => Some(dir.clone()),
                _ => folder,
            };
            match chosen {
                Some(dir) => picker::accept(vec![dir], filter),
                None => s.notice = "Open a folder to select it".into(),
            }
        }
        picker::Mode::Open => {
            let takes_folders = !request.folder_label.is_empty();
            if typed.is_empty() {
                match selected.as_slice() {
                    [(true, dir)] if takes_folders => picker::accept(vec![dir.clone()], filter),
                    [(true, dir)] => enter(s, dir.clone()),
                    _ => s.notice = "Choose a file".into(),
                }
                return;
            }
            if let [only] = typed.as_slice()
                && only.is_dir()
            {
                if takes_folders {
                    picker::accept(vec![only.clone()], filter);
                }
                return enter(s, only.clone());
            }
            if let Some(missing) = typed.iter().find(|path| !path.is_file()) {
                s.notice = format!("{} was not found", missing.display());
                return;
            }
            if typed.len() > 1 && !request.multi {
                s.notice = "Choose one file".into();
                return;
            }
            picker::accept(typed, filter);
        }
        picker::Mode::Save => {
            let Some(path) = typed.into_iter().next() else {
                s.notice = if text.is_empty() { "Type a file name".into() } else { "Open a folder to save in".into() };
                return;
            };
            if path.is_dir() {
                return enter(s, path);
            }
            let path = picker::with_extension(request, filter, path);
            if !path.parent().is_some_and(Path::is_dir) {
                s.notice = format!("{} does not exist", path.parent().unwrap_or(&path).display());
                return;
            }
            if path.is_dir() {
                return enter(s, path);
            }
            if path.exists() && request.overwrite_prompt && confirm.as_ref() != Some(&path) {
                if let Some(pick) = s.pick.as_mut() {
                    pick.confirm = Some(path);
                }
                return;
            }
            picker::accept(vec![path], filter);
        }
    }
}

/// The picker bar above the status bar: the name box, the file types, and the
/// buttons that answer the app. Empty in an ordinary window.
fn picker_bar(s: &App, p: Paint) -> El {
    let (Some(pick), Some(request)) = (&s.pick, picker::request()) else {
        return el().key("pick-none");
    };
    let bar = row()
        .key("pick-bar")
        .w_full()
        .h(52.0)
        .fill(p.status)
        .px(12.0)
        .gap(8.0)
        .items_center();
    if let Some(path) = &pick.confirm {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        return bar
            .child(text(format!("{name} already exists. Replace it?")).font(UI_TEXT).color(p.text).grow(1.0).truncate())
            .child(dialog_button(p, "Replace", true, false).key("pick-replace").on_press(|s: &mut App| pick_submit(s)))
            .child(dialog_button(p, "No", false, false).key("pick-keep").on_press(|s: &mut App| {
                if let Some(pick) = s.pick.as_mut() {
                    pick.confirm = None;
                }
            }));
    }
    let field = if request.mode == picker::Mode::Folder {
        let shown = match selected_items(s).as_slice() {
            [(true, dir)] => dir.to_string_lossy().into_owned(),
            _ => pick_folder(s).map(|dir| dir.to_string_lossy().into_owned()).unwrap_or_default(),
        };
        row()
            .key("pick-folder")
            .grow(1.0)
            .min_w(0.0)
            .h(FIELD_H)
            .px(10.0)
            .items_center()
            .child(text(shown).font(UI_TEXT).color(p.secondary).truncate())
    } else {
        row()
            .key("pick-name-field")
            .grow(1.0)
            .min_w(0.0)
            .h(FIELD_H)
            .radius(4.0)
            .fill(p.field)
            .border(p.hair, p.field_line)
            .px(10.0)
            .items_center()
            .child(
                text_input(&pick.name, UI_TEXT)
                    .key("pick-name")
                    .grow(1.0)
                    .min_w(0.0)
                    .single_line()
                    .color(p.text)
                    .placeholder(if request.mode == picker::Mode::Save { "File name" } else { "Choose or type a file name" }, p.tertiary)
                    .on_edit(|s: &mut App| &mut s.pick.as_mut().expect("picking").name)
                    .on_submit(|s: &mut App, _tx: &mut Tx| pick_submit(s)),
            )
    };
    let label = match request.mode {
        picker::Mode::Folder => "Folder:",
        _ => "File name:",
    };
    let mut bar = bar.child(text(label).font(UI_TEXT).color(p.secondary)).child(field);
    if request.mode != picker::Mode::Folder
        && let Some(filter) = request.filters.get(pick.filter)
    {
        let caption = if filter.name.trim().is_empty() { filter.spec.clone() } else { filter.name.clone() };
        bar = bar.child(
            row()
                .key("pick-type")
                .w(220.0)
                .h(FIELD_H)
                .radius(4.0)
                .fill(p.field)
                .border(p.hair, p.field_line)
                .hover(p.hover)
                .px(10.0)
                .gap(6.0)
                .items_center()
                .drawn_rect_into(&s.rect_pick_type)
                .child(text(caption).font(UI_TEXT).color(p.text).grow(1.0).truncate())
                .child(ico(p, Ico::ChevronDown, 10.0, p.secondary))
                .help("File type")
                .on_press(|s: &mut App| {
                    let r = s.rect_pick_type.get();
                    open_drop(s, DropMenu::PickType, r);
                }),
        );
    }
    bar.child(
        text("Use Windows' dialog")
            .key("pick-windows")
            .font(CAPTION)
            .color(p.tertiary)
            .help("Show Windows' own dialog for this pick")
            .on_press(|_: &mut App| picker::use_windows_dialog()),
    )
    .child(dialog_button(p, &picker::ok_label(request), true, false).key("pick-ok").on_press(|s: &mut App| pick_submit(s)))
    .child(dialog_button(p, "Cancel", false, false).key("pick-cancel").on_press(|_: &mut App| picker::cancel()))
}

/// Open a Home Recent row, which is always a file.
fn open_recent(s: &mut App, i: usize) {
    let Some(e) = s.entries.get(i) else { return };
    let path = e.path.clone();
    let is_dir = e.is_dir;
    open_path(s, &path, is_dir);
    // The opened file moves to the front of the list.
    refresh_recent(s);
}

/// Show the dialog that asks which application opens this file. The platform's
/// answer is collected on a worker thread: on Linux that runs `xdg-mime` twice.
fn start_open_with(s: &mut App, path: String, name: String) {
    open_dialog(s, Dialog::OpenWith {
        path: path.clone(),
        name,
        data: None,
        selected: None,
        remember: false,
    });
    // The list keeps the icons the dialog draws.
    s.openwith_list = Some(OpenWithList { path: path.clone(), data: None, icons: Vec::new() });
    ask_open_with(s, path);
}

/// Ask the worker which apps open `path`. The answer lands in the dialog
/// and the submenu, whichever is showing that file.
fn ask_open_with(s: &mut App, path: String) {
    let (tx, rx) = std::sync::mpsc::channel();
    s.openwith_rx = Some(rx);
    let waker = s.waker.clone();
    // A drive file is asked about through a local file of the same type.
    let listed = cloudui::stand_in(s, &path);
    std::thread::spawn(move || {
        let answer = openwith::open_with(&listed);
        if tx.send((path, answer)).is_ok()
            && let Some(wake) = waker
        {
            wake();
        }
    });
}

/// Show the "Open with" submenu of the right-click menu opened at `menu`,
/// asking for its apps unless they are already here or on their way.
fn open_openwith_sub(s: &mut App, menu: (f32, f32), path: &str) {
    s.openwith_close_at = None;
    s.openwith_sub = Some(menu);
    if s.openwith_list.as_ref().is_some_and(|list| list.path == path) {
        return;
    }
    s.openwith_list = Some(OpenWithList { path: path.to_string(), data: None, icons: Vec::new() });
    ask_open_with(s, path.to_string());
}

/// The pointer moved onto another row of the menu: close the submenu after a
/// short wait, which reaching the submenu cancels.
fn leave_openwith_row(s: &mut App) {
    if s.openwith_sub.is_some() && s.openwith_close_at.is_none() {
        s.openwith_close_at = Some(Instant::now() + std::time::Duration::from_millis(OPENWITH_CLOSE_MS));
    }
}

/// How long the submenu waits after the pointer leaves for another row.
const OPENWITH_CLOSE_MS: u64 = 300;

/// The pictures for a list of apps, ready to draw: pixels already read are
/// handed over, an image file goes to the shared decoder.
fn openwith_icons(data: &openwith::OpenWith) -> Vec<Option<Pixels>> {
    data.apps
        .iter()
        .map(|app| match &app.icon {
            Some(openwith::AppIcon::Rgba { width, height, rgba }) => {
                let px = Pixels::new();
                px.set(*width, *height, rgba.clone());
                Some(px)
            }
            Some(openwith::AppIcon::File(file)) => Some(image_cache().file(file, 16.0, 2.0).pixels().clone()),
            None => None,
        })
        .collect()
}

/// Drain the "Open with" worker's answer into the dialog or the submenu; true
/// to redraw.
fn drain_openwith(s: &mut App) -> bool {
    let Some(rx) = s.openwith_rx.take() else {
        return false;
    };
    let mut answer = None;
    while let Ok(data) = rx.try_recv() {
        answer = Some(data);
    }
    let Some((path, data)) = answer else {
        // Still being listed; keep the receiver for the next frame.
        s.openwith_rx = Some(rx);
        return false;
    };
    if let Some(list) = s.openwith_list.as_mut().filter(|list| list.path == path) {
        list.icons = openwith_icons(&data);
        list.data = Some(data.clone());
    }
    let default = data.default_app.clone();
    let first = data.apps.first().map(|app| app.id.clone());
    if let Some(Dialog::OpenWith { path: shown, data: slot, selected, .. }) = &mut s.dialog
        && *shown == path
    {
        *slot = Some(data);
        // The platform's current default is offered first, as Explorer does.
        *selected = default.or(first);
    }
    true
}

/// Start one app with the file on a worker: on Windows the handler is found
/// and invoked in an apartment of its own, which can take a moment, and a
/// failure comes back as a notice.
fn launch_with(s: &mut App, path: &str, app_id: &str) {
    // A drive file goes to the app as its kept copy, fetched first.
    if cloud::is_cloud(path) {
        return cloudui::open_file_then(s, path, cloudui::Then::App(app_id.to_string()));
    }
    launch_local_with(s, path, app_id);
}

/// `launch_with` for a file on this computer.
pub(crate) fn launch_local_with(s: &mut App, path: &str, app_id: &str) {
    let (path, app_id) = (path.to_string(), app_id.to_string());
    let tx = s.shell_tx.clone();
    let waker = s.waker.clone();
    std::thread::spawn(move || {
        if tx.send(ShellMsg::Ran(openwith::open_with_app(&path, &app_id))).is_ok()
            && let Some(wake) = waker
        {
            wake();
        }
    });
}

/// "Choose another app": Windows' own picker, which can browse for any
/// program and make it the default, as Explorer's does. Elsewhere Lyre's
/// dialog lists the apps and can set the default itself.
fn choose_another_app(s: &mut App, path: String, name: String) {
    s.menu = None;
    if cfg!(target_os = "windows") {
        if cloud::is_cloud(&path) {
            return cloudui::open_file_then(s, &path, cloudui::Then::Picker);
        }
        if let Err(e) = shell::open_with_picker(&path) {
            s.notice = e;
        }
    } else {
        start_open_with(s, path, name);
    }
}

/// Windows' own app picker for a file on this computer.
pub(crate) fn pick_app_for_local(path: &str) -> Result<(), String> {
    shell::open_with_picker(path)
}

/// Open the file in one chosen application, optionally making it the default
/// for this file's type first.
fn apply_open_with(s: &mut App, path: &str, app_id: &str, remember: bool) {
    record_recent(s, path);
    if remember {
        if let Err(err) = openwith::set_default_app(&cloudui::stand_in(s, path), app_id) {
            s.notice = err;
        } else {
            s.notice = "Default application set".into();
        }
    }
    launch_with(s, path, app_id);
}

/// Global shortcuts. Returns true when the key was handled. Editing keys are
/// left to a focused field or an open dialog.
/// The keys the dialog on screen answers: Enter or Space presses the button the
/// keyboard is on, the arrows walk between the buttons, and Escape is handled
/// before this. A dialog with a field in it leaves every key to that field,
/// which submits with Enter and moves the caret with the arrows.
fn dialog_key(s: &mut App, key: &Key) -> bool {
    let buttons = dialog_buttons(s.dialog.as_ref());
    if buttons.is_empty() {
        return false;
    }
    let typing = match s.dialog.as_ref() {
        Some(Dialog::Rename { edit, .. })
        | Some(Dialog::NewFolder { edit, .. })
        | Some(Dialog::NewFile { edit, .. }) => edit.focused,
        _ => false,
    };
    if typing {
        return false;
    }
    let index = dialog_focus_index(s, buttons.len());
    match key {
        Key::Enter => {
            press_dialog_button(s, buttons[index]);
            true
        }
        // A space is a character, not a named key.
        Key::Text(text) if text == " " => {
            press_dialog_button(s, buttons[index]);
            true
        }
        Key::Left | Key::Up => {
            s.dialog_focus = if index == 0 { buttons.len() - 1 } else { index - 1 };
            true
        }
        Key::Right | Key::Down => {
            s.dialog_focus = if index + 1 >= buttons.len() { 0 } else { index + 1 };
            true
        }
        _ => false,
    }
}

fn handle_key(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.key == Key::Escape && (s.drag.is_some() || s.os_hover.is_some()) {
        s.drag = None;
        s.drag_press = None;
        s.os_hover = None;
        return true;
    }
    if s.address_edit.is_some() {
        match ev.key {
            Key::Escape => {
                s.address_edit = None;
                return true;
            }
            Key::Enter => {
                commit_address(s);
                return true;
            }
            _ => return false,
        }
    }
    if s.customize_open {
        if ev.key == Key::Escape {
            s.customize_open = false;
        }
        return true;
    }
    if s.custom_open {
        if ev.key == Key::Escape {
            s.custom_open = false;
            s.custom_hex_invalid = false;
            return true;
        }
        if s.custom_hex.focused {
            return false;
        }
        return true;
    }
    if s.cloud.add.is_some() {
        return cloudui::add_key(s, &ev.key);
    }
    if let Some(handled) = cloudui::page_key(s, &ev.key) {
        return handled;
    }
    if s.dialog.is_some() {
        if ev.key == Key::Escape {
            close_dialog(s);
            return true;
        }
        return dialog_key(s, &ev.key);
    }
    if s.menu.is_some() {
        if ev.key == Key::Escape {
            s.menu = None;
        }
        return true;
    }
    if s.pick.as_ref().is_some_and(|pick| pick.name.focused) {
        match ev.key {
            Key::Escape => picker::cancel(),
            Key::Enter => {
                pick_submit(s);
                return true;
            }
            _ => return false,
        }
    }
    if s.search_edit.focused {
        return false;
    }
    // While the filter bar is up, Escape, Backspace and Ctrl+A edit it rather
    // than clearing the selection, going up a level or selecting every row.
    if quick_filter_active(s) {
        if ev.is_command('a') {
            s.quick_filter_all = true;
            return true;
        }
        match ev.key {
            Key::Escape => {
                close_quick_filter(s, tx);
                return true;
            }
            Key::Backspace => {
                let mut text = s.quick_filter.clone();
                if s.quick_filter_all || ev.mods.ctrl || ev.mods.cmd {
                    text.clear();
                } else {
                    text.pop();
                }
                s.quick_filter_backspace_at = Some(Instant::now());
                if text.is_empty() {
                    close_quick_filter(s, tx);
                } else {
                    set_quick_filter(s, text, tx);
                }
                return true;
            }
            _ => {}
        }
        // Anything else (an arrow, Enter) leaves the text in place, unselected.
        if typed_text(ev).is_none() {
            s.quick_filter_all = false;
        }
    }
    // Backspace emptied the bar a moment ago: a held key's repeats, or a few
    // quick presses, stop at the empty bar instead of leaving the folder. Each
    // one swallowed keeps the guard up, so only a pause lets Backspace go up.
    if ev.key == Key::Backspace
        && let Some(at) = s.quick_filter_backspace_at
    {
        if at.elapsed() < QUICK_FILTER_BACKSPACE_HOLD {
            s.quick_filter_backspace_at = Some(Instant::now());
            return true;
        }
        s.quick_filter_backspace_at = None;
    }
    if ev.is_command('l')
        || (ev.mods.alt && matches!(&ev.key, Key::Text(t) if t.eq_ignore_ascii_case("d")))
    {
        begin_address_edit(s);
        return true;
    }
    if ev.key == Key::Escape {
        // A folder still being read is the next thing Escape should stop.
        if s.scan_rx.is_some() {
            cancel_scan(s);
            s.notice = "Stopped reading the folder".into();
            return true;
        }
        if !s.selected.is_empty() {
            clear_selection(s);
            return true;
        }
        if s.pick.is_some() {
            picker::cancel();
        }
        return false;
    }
    if ev.is_command('c') {
        copy_selection(s);
        return true;
    }
    // Undo and redo, before the rest: Ctrl+Shift+Z is a redo too, the way most
    // editors spell it.
    if ev.is_command('z') {
        return if ev.mods.shift { redo_last(s) } else { undo_last(s) };
    }
    if ev.is_command('y') {
        return redo_last(s);
    }
    if ev.is_command('x') {
        cut_selection(s);
        return true;
    }
    if ev.is_command('v') {
        begin_paste(s);
        return true;
    }
    if ev.is_command('a') {
        select_all(s);
        return true;
    }
    if ev.is_command('t') {
        new_tab(s);
        return true;
    }
    if ev.is_command('w') {
        close_tab_at(s, s.active_tab);
        return true;
    }
    // Alt plus an arrow walks the history. Checked before the plain arrows below,
    // which move the selection instead.
    if ev.mods.alt {
        match ev.key {
            Key::Left => {
                go_back(s);
                return true;
            }
            Key::Right => {
                go_forward(s);
                return true;
            }
            Key::Up => {
                go_up(s);
                return true;
            }
            Key::Enter => {
                open_properties(s);
                return true;
            }
            _ => {}
        }
    }
    if ev.key == Key::Function(5) {
        refresh_folder(s);
        return true;
    }
    if ev.key == Key::Function(4) {
        begin_address_edit(s);
        return true;
    }
    if ev.key == Key::Function(3) || ev.is_command('f') || ev.is_command('e') {
        s.search_edit.focused = true;
        return true;
    }
    if ev.is_command('b') {
        s.nav_open = !s.nav_open;
        return true;
    }
    // Ctrl+Shift+N and Ctrl+Shift+C come before the plain Ctrl letters so the
    // shifted forms are not mistaken for new-tab and copy.
    if ev.mods.ctrl && ev.mods.shift {
        match &ev.key {
            Key::Text(t) if t.eq_ignore_ascii_case("n") => {
                begin_new_folder(s);
                return true;
            }
            Key::Text(t) if t.eq_ignore_ascii_case("c") => {
                copy_path(s, tx);
                return true;
            }
            // Explorer's large-icons and details accelerators. The digit arrives
            // as its shifted symbol on most layouts, so both spellings count.
            Key::Text(t) if t.as_str() == "2" || t.as_str() == "@" => {
                s.mode = Mode::Tiles;
                return true;
            }
            Key::Text(t) if t.as_str() == "6" || t.as_str() == "^" => {
                s.mode = Mode::Details;
                return true;
            }
            _ => {}
        }
    }
    // Ctrl+1 through Ctrl+9 select a tab; 9 is the last, as in a browser.
    if ev.mods.ctrl
        && let Key::Text(t) = &ev.key
        && let Ok(digit) = t.parse::<usize>()
        && (1..=9).contains(&digit)
        && !s.tabs.is_empty()
    {
        let index = if digit == 9 {
            s.tabs.len() - 1
        } else {
            (digit - 1).min(s.tabs.len() - 1)
        };
        switch_tab(s, index);
        return true;
    }
    // In a folder, typing narrows the list to the names that contain what has
    // been typed, shown in a floating bar. A space starts nothing: it toggles
    // the focused row until there is a filter for it to be part of.
    if matches!(s.view, View::Files | View::Remote)
        && !s.searching
        && let Some(text) = typed_text(ev)
        && (text != " " || !s.quick_filter.is_empty())
    {
        let mut next = if s.quick_filter_all { String::new() } else { s.quick_filter.clone() };
        next.push_str(text);
        set_quick_filter(s, next, tx);
        return true;
    }
    // Elsewhere typing jumps to the first name that starts with what has been
    // typed, the buffer clearing after a pause so two separate jumps do not
    // compound.
    if let Key::Text(text) = &ev.key
        && !ev.mods.ctrl
        && !ev.mods.alt
        && !ev.mods.cmd
        && !text.is_empty()
    {
        // A space is not the start of a name; it toggles the focused row.
        if text == " " {
            toggle_focused(s);
            return true;
        }
        if s.type_ahead_at.elapsed() > std::time::Duration::from_millis(900) {
            s.type_ahead.clear();
        }
        s.type_ahead.push_str(&text.to_lowercase());
        s.type_ahead_at = Instant::now();
        if jump_to_prefix(s) {
            return true;
        }
    }
    match ev.key {
        Key::Delete => {
            begin_delete(s, ev.mods.shift);
            true
        }
        Key::Function(2) => {
            begin_rename(s);
            true
        }
        Key::Enter => {
            // A picker confirms what is selected; a folder still opens.
            if s.pick.is_some() && !focused_is_dir(s) {
                pick_submit(s);
            } else {
                open_selected(s);
            }
            true
        }
        Key::Backspace => {
            go_up(s);
            true
        }
        Key::Left => {
            move_focus(s, focus_row(s).saturating_sub(1), ev.mods, tx);
            true
        }
        Key::Right => {
            move_focus(s, focus_row(s) + 1, ev.mods, tx);
            true
        }
        Key::Up => {
            let step = grid_columns(s);
            let cur = focus_row(s);
            if cur >= step {
                move_focus(s, cur - step, ev.mods, tx);
            }
            true
        }
        Key::Down => {
            let step = grid_columns(s);
            let cur = focus_row(s);
            let len = display_len(s);
            if cur + step < len {
                move_focus(s, cur + step, ev.mods, tx);
            } else if len > 0 && step > 1 && cur / step < (len - 1) / step {
                move_focus(s, len - 1, ev.mods, tx);
            }
            true
        }
        Key::Home => {
            move_focus(s, 0, ev.mods, tx);
            true
        }
        Key::End => {
            move_focus(s, display_len(s).saturating_sub(1), ev.mods, tx);
            true
        }
        Key::PageUp => {
            move_focus(s, focus_row(s).saturating_sub(10), ev.mods, tx);
            true
        }
        Key::PageDown => {
            let last = display_len(s).saturating_sub(1);
            move_focus(s, (focus_row(s) + 10).min(last), ev.mods, tx);
            true
        }
        Key::Tab if ev.mods.cmd || ev.mods.ctrl => {
            let len = s.tabs.len();
            if len > 1 {
                let delta = if ev.mods.shift { len - 1 } else { 1 };
                switch_tab(s, (s.active_tab + delta) % len);
            }
            true
        }
        _ => false,
    }
}

/// Reload the folder on screen, the way F5 does.
fn refresh_folder(s: &mut App) {
    if s.view == View::Files {
        let root = s.root.clone();
        set_location(s, root);
    } else if s.view == View::Remote {
        cloudui::reload(s);
    } else if s.view == View::Cloud {
        cloudui::refresh_drives(s, true);
    } else if s.view == View::ThisPc {
        refresh_volumes(s);
    } else if s.view == View::RecycleBin {
        spawn_bin_scan(s);
    } else if s.view == View::Gallery {
        refresh_gallery(s);
    } else {
        // Quick Access: its tiles are fixed and its list is the recent files.
        refresh_recent(s);
    }
}

/// The Properties dialog for the focused row, as Alt+Enter asks for it.
fn open_properties(s: &mut App) {
    let Some(index) = s.focused.or_else(|| s.selected.first().copied()) else {
        return;
    };
    let entry = if s.searching {
        s.search_hits.get(index).map(|hit| &hit.entry)
    } else {
        s.entries.get(index)
    };
    if let Some(entry) = entry {
        let details = metadata::describe(
            Path::new(&entry.path),
            entry.is_dir,
            kind_label(entry.kind),
        );
        open_dialog(s, Dialog::Properties(Box::new(details)));
    }
}

/// Put the selected paths on the clipboard as text, one per line.
fn copy_path(s: &mut App, tx: &mut Tx) {
    let paths = selected_paths(s);
    if paths.is_empty() {
        return;
    }
    let text: Vec<String> = paths
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    tx.copy(text.join("\n"));
    s.notice = if paths.len() == 1 {
        "Path copied to clipboard".into()
    } else {
        format!("{} paths copied to clipboard", paths.len())
    };
}

/// Select or deselect the focused row, which is what Space does in Explorer.
fn toggle_focused(s: &mut App) {
    let Some(index) = s.focused else { return };
    if s.selected.contains(&index) {
        s.selected.retain(|&selected| selected != index);
        update_selection_detail(s);
    } else {
        select_entry(s, index);
    }
}

/// Focus and select the first row whose name begins with what has been typed.
fn jump_to_prefix(s: &mut App) -> bool {
    if s.type_ahead.is_empty() {
        return false;
    }
    let prefix = s.type_ahead.clone();
    let mut hit = None;
    for row in 0..display_len(s) {
        let (index, entry) = display_entry(s, row);
        if display_name(s, entry).to_lowercase().starts_with(&prefix) {
            hit = Some(index);
            break;
        }
    }
    match hit {
        Some(index) => {
            select_entry(s, index);
            s.focused = Some(index);
            true
        }
        None => false,
    }
}

fn file_row(s: &App, i: usize, p: Paint) -> El {
    let (ei, e) = display_entry(s, i);
    let selected = is_selected(s, ei);
    let focused = s.focused == Some(ei);
    let widths = column_widths(s);
    let mut line = row()
        .key(format!("row-{i}"))
        .w(if s.searching { row_width(s).max(content_width(s)) } else { row_width(s) })
        .h(row_h(s))
        .items_center()
        .fill(if selected || drop_hot(s, &format!("row:{}", e.path)) { p.row_sel } else { Color::TRANSPARENT })
        .hover(p.hover)
        .opacity(if is_cut(s, &e.path) { 0.4 } else { 1.0 });
    if s.reveal == Some(ei) {
        line = line.border(2.0, p.accent);
    } else if focused && selected {
        line = line.border(p.hair, p.focus_line);
    }
    let mut line = line
        .child(
            row()
                .w(widths[0])
                .min_w(0.0)
                .pl(12.0)
                .pr(8.0)
                .gap(8.0)
                .items_center()
                .child(entry_icon(s, e, p, 16.0))
                .child(
                    name_text(s, e, ei, ROW_TEXT, p.text, p)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                ),
        )
        .child(el().w(COL_SEP_W).h(16.0).center().child(el().w(p.hair).h(16.0).fill(p.soft_line)))
        .child(
            col()
                .w(widths[1])
                .min_w(0.0)
                .pl(12.0)
                .child(
                    text(e.modified.as_str())
                        .font(ROW_TEXT)
                        .color(p.secondary)
                        .min_w(0.0)
                        .truncate(),
                ),
        )
        .child(el().w(COL_SEP_W).h(16.0).center().child(el().w(p.hair).h(16.0).fill(p.soft_line)))
        .child(
            col().w(widths[2]).min_w(0.0).pl(12.0).pr(8.0).child(
                text(e.type_label.as_str())
                    .font(ROW_TEXT)
                    .color(p.secondary)
                    .w_full()
                    .truncate(),
            ),
        )
        .child(el().w(COL_SEP_W).h(16.0).center().child(el().w(p.hair).h(16.0).fill(p.soft_line)))
        .child(
            col().w(widths[3]).min_w(0.0).pl(8.0).pr(12.0).child(
                text(e.size_label())
                    .font(ROW_TEXT)
                    .color(p.secondary)
                    .w_full()
                    .align(Align::End),
            ),
        )
        .child(el().w(COL_SEP_W).h(16.0).center().child(el().w(p.hair).h(16.0).fill(p.soft_line)));
    if s.searching {
        let parent = Path::new(&e.path)
            .parent()
            .map(|dir| dir.to_string_lossy().into_owned())
            .unwrap_or_default();
        line = line.child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .pl(12.0)
                .pr(12.0)
                .child(
                    text(parent)
                        .font(ROW_TEXT)
                        .color(p.tertiary)
                        .w_full()
                        .truncate(),
                ),
        );
    }
    os_drag_source(marquee_track(
        line.on_press_tx(move |s: &mut App, tx: &mut Tx| {
            click_select(s, ei, tx.mods());
        })
        .on_drag(move |s: &mut App, d: &mut rune::Drag, tx: &mut Tx| row_drag(s, i, ei, d, tx))
        .on_double_press(move |s: &mut App| {
            select_entry(s, ei);
            open_selected(s);
        })
        .on_secondary_press(move |s: &mut App, at: rune::PointerPress, _tx: &mut Tx| {
            if !is_selected(s, ei) {
                select_entry(s, ei);
            }
            s.menu = Some(Menu::Context { scope: CtxScope::Item, target: ei, x: at.x, y: at.y });
        }),
        i,
    ), ei)
}

/// Wrap list content in a scroll viewport plus a drawn scrollbar gutter. The
/// viewport reports its offset into Live bindings each frame; the window-level
/// thumb follows without a view re-run, and the gutter reserves its lane.
fn scrollable(s: &App, p: Paint, content: El) -> El {
    let track = s.scroll_track.clone();
    let thumb = s.scroll_thumb.clone();
    let vis = s.scroll_vis.clone();
    let max = s.scroll_max.clone();
    let off = s.scroll_off.clone();
    let viewport = col()
        .key("viewport")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .h_full()
        // The band starts here rather than on the rows: the empty space below a
        // short listing belongs to this scrolling area, so a handler on the rows
        // alone only answered to the right of them. A press on a row still
        // belongs to the row, which takes the drag before this does.
        .on_drag(|s: &mut App, d: &mut rune::Drag, tx: &mut Tx| marquee_drag(s, d, tx))
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .on_scroll_offset(move |at| {
            max.set(at.max[1]);
            off.set(at.offset[1]);
            let t = track.get();
            if at.max[1] <= 0.5 || t[3] <= 0.0 {
                vis.set(0.0);
                return;
            }
            vis.set(1.0);
            let h = (at.viewport[1] / (at.viewport[1] + at.max[1]) * t[3]).max(28.0);
            let y = t[1] + (at.offset[1] / at.max[1]) * (t[3] - h);
            thumb.set([t[0] + (GUTTER_W - 6.0) / 2.0, y, 6.0, h]);
        })
        .drawn_rect_into(&s.viewport_rect);
    row()
        .key("list-area")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(viewport.child(content))
        .child(
            el().key("scroll-track")
                .w(GUTTER_W)
                .h_full()
                .drawn_rect_into(&s.scroll_track)
                .on_drag(|s: &mut App, d: &mut rune::Drag, tx: &mut Tx| {
                    let max = s.scroll_max.get();
                    if max <= 0.0 || !matches!(d.phase, Phase::Down) {
                        return;
                    }
                    let thumb = s.scroll_thumb.get();
                    let range = (d.h - thumb[3]).max(1.0);
                    let off = ((d.y - thumb[3] / 2.0) / range * max).clamp(0.0, max);
                    tx.scroll_to_instant("viewport", 0.0, off);
                }),
        )
        .child(marquee_overlay(s, p))
}

fn details_rows(s: &App, p: Paint) -> El {
    let list = if !s.groups.is_empty() && !s.searching {
        let mut list = col().key("rows").w_full();
        for i in 0..s.visible.len() {
            if let Some((_, label)) = s.groups.iter().find(|(start, _)| *start == i) {
                list = list.child(group_header(p, label));
            }
            list = list.child(file_row(s, i, p));
        }
        list
    } else {
        col()
            .key("rows")
            .w_full()
            .growth(GrowthSpec::default())
            .virtual_rows(
                display_len(s),
                row_h(s),
                |s: &App, i| Cow::Borrowed(display_entry(s, i).1.path.as_str()),
                move |s: &App, i| file_row(s, i, p),
            )
    };
    scrollable(s, p, list)
}

fn grid_tile(s: &App, i: usize, p: Paint) -> El {
    let (ei, e) = display_entry(s, i);
    let selected = is_selected(s, ei);
    let preview = if e.fixture && e.kind == Kind::Image {
        let at = ["095523", "103957", "104522", "111606", "111619"]
            .iter()
            .position(|t| e.name.ends_with(t))
            .unwrap_or(0);
        screenshot_thumb(at, 90.0, 72.0)
    } else if previewable(e) {
        thumb_rect(s, e, p, 90.0, 72.0, 128)
    } else {
        el().w(90.0).h(72.0).center().child(entry_icon(s, e, p, 44.0))
    };
    let mut tile = col()
        .key(format!("tile-{i}"))
        .w(106.0)
        .radius(4.0)
        .fill(if selected || drop_hot(s, &format!("tile-{i}")) || drop_hot(s, &format!("row:{}", e.path)) { p.rail_sel } else { Color::TRANSPARENT })
        .hover(p.hover)
        .pt(8.0)
        .pb(8.0)
        .px(6.0)
        .gap(6.0)
        .items_center()
        .opacity(if is_cut(s, &e.path) { 0.4 } else { 1.0 })
        .child(preview)
        .child(
            name_text(s, e, ei, CAPTION, p.text, p)
                .w(94.0)
                .align(Align::Center)
                .max_lines(3),
        );
    if selected {
        tile = tile.border(p.hair, p.focus_line);
    }
    os_drag_source(marquee_track(
        tile.on_press_tx(move |s: &mut App, tx: &mut Tx| {
            click_select(s, ei, tx.mods());
        })
        .on_drag(move |s: &mut App, d: &mut rune::Drag, tx: &mut Tx| row_drag(s, i, ei, d, tx))
        .on_double_press(move |s: &mut App| {
            select_entry(s, ei);
            open_selected(s);
        })
        .on_secondary_press(move |s: &mut App, at: rune::PointerPress, _tx: &mut Tx| {
            if !is_selected(s, ei) {
                select_entry(s, ei);
            }
            s.menu = Some(Menu::Context { scope: CtxScope::Item, target: ei, x: at.x, y: at.y });
        }),
        i,
    ), ei)
}

fn grid_rows(s: &App, p: Paint) -> El {
    let tiles = row()
        .key("tiles")
        .w_full()
        .flex_wrap()
        .pt(12.0)
        .px(16.0)
        .gap(8.0)
        .children((0..display_len(s)).map(|i| grid_tile(s, i, p)))
        ;
    scrollable(s, p, tiles)
}

/// List view: a compact small-icon + name flow, denser under Compact view.
fn list_item(s: &App, i: usize, p: Paint) -> El {
    let (ei, e) = display_entry(s, i);
    let selected = is_selected(s, ei);
    let mut item = row()
        .key(format!("litem-{i}"))
        .w(230.0)
        .h(if s.compact { 22.0 } else { 26.0 })
        .radius(4.0)
        .fill(if selected || drop_hot(s, &format!("litem-{i}")) || drop_hot(s, &format!("row:{}", e.path)) { p.rail_sel } else { Color::TRANSPARENT })
        .hover(p.hover)
        .px(6.0)
        .gap(8.0)
        .items_center()
        .opacity(if is_cut(s, &e.path) { 0.4 } else { 1.0 })
        .child(entry_icon(s, e, p, 16.0))
        .child(
            name_text(s, e, ei, ROW_TEXT, p.text, p)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        );
    if selected {
        item = item.border(p.hair, p.focus_line);
    }
    os_drag_source(marquee_track(
        item.on_press_tx(move |s: &mut App, tx: &mut Tx| {
            click_select(s, ei, tx.mods());
        })
        .on_double_press(move |s: &mut App| {
            select_entry(s, ei);
            open_selected(s);
        })
        .on_secondary_press(move |s: &mut App, at: rune::PointerPress, _tx: &mut Tx| {
            if !is_selected(s, ei) {
                select_entry(s, ei);
            }
            s.menu = Some(Menu::Context { scope: CtxScope::Item, target: ei, x: at.x, y: at.y });
        }),
        i,
    ), ei)
}

fn list_rows(s: &App, p: Paint) -> El {
    let items = row()
        .key("list-items")
        .w_full()
        .flex_wrap()
        .pt(8.0)
        .px(12.0)
        .gap(2.0)
        .children((0..display_len(s)).map(|i| list_item(s, i, p)));
    scrollable(s, p, items)
}

/// Tiles view: a medium icon with the name and a type/size subtitle.
fn tile_item(s: &App, i: usize, p: Paint) -> El {
    let (ei, e) = display_entry(s, i);
    let selected = is_selected(s, ei);
    let subtitle = if e.is_dir {
        e.type_label.clone()
    } else {
        format!("{}  {}", e.type_label, e.size_label())
    };
    let mut tile = row()
        .key(format!("tileitem-{i}"))
        .w(268.0)
        .h(64.0)
        .radius(4.0)
        .fill(if selected || drop_hot(s, &format!("tileitem-{i}")) || drop_hot(s, &format!("row:{}", e.path)) { p.rail_sel } else { Color::TRANSPARENT })
        .hover(p.hover)
        .px(8.0)
        .gap(10.0)
        .items_center()
        .opacity(if is_cut(s, &e.path) { 0.4 } else { 1.0 })
        .child(if previewable(e) {
            thumb_rect(s, e, p, 40.0, 40.0, 64)
        } else {
            entry_icon(s, e, p, 32.0)
        })
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(name_text(s, e, ei, ROW_TEXT, p.text, p).w_full().truncate())
                .child(text(subtitle.as_str()).font(CAPTION).color(p.tertiary).w_full().truncate()),
        );
    if selected {
        tile = tile.border(p.hair, p.focus_line);
    }
    os_drag_source(marquee_track(
        tile.on_press_tx(move |s: &mut App, tx: &mut Tx| {
            click_select(s, ei, tx.mods());
        })
        .on_drag(move |s: &mut App, d: &mut rune::Drag, tx: &mut Tx| row_drag(s, i, ei, d, tx))
        .on_double_press(move |s: &mut App| {
            select_entry(s, ei);
            open_selected(s);
        })
        .on_secondary_press(move |s: &mut App, at: rune::PointerPress, _tx: &mut Tx| {
            if !is_selected(s, ei) {
                select_entry(s, ei);
            }
            s.menu = Some(Menu::Context { scope: CtxScope::Item, target: ei, x: at.x, y: at.y });
        }),
        i,
    ), ei)
}

fn tiles_rows(s: &App, p: Paint) -> El {
    let tiles = row()
        .key("tiles-view")
        .w_full()
        .flex_wrap()
        .pt(12.0)
        .px(16.0)
        .gap(8.0)
        .children((0..display_len(s)).map(|i| tile_item(s, i, p)));
    scrollable(s, p, tiles)
}

fn quick_tile(s: &App, p: Paint, label: &str, mark: Ico, top: &str, bottom: &str, back: &str, nav: usize) -> El {
    // A tile is as wide as its room allows: a fixed one was wider than a narrow
    // window's page, so the last tile in every line hung past the edge.
    let width = 272.0_f32.min((content_width(s) - 24.0).max(150.0));
    row()
        .key(format!("drop-place-{nav}"))
        .on_drop_files(move |s: &mut App, files, tx: &mut Tx| {
            take_drop(s, place_path(nav).map(DropTarget::Folder), files, tx);
        })
        .fill(if drop_hot(s, &format!("drop-place-{nav}")) { p.hover } else { Color::TRANSPARENT })
        .w(width)
        .h(60.0)
        .radius(4.0)
        .hover(p.hover)
        .px(12.0)
        .gap(12.0)
        .items_center()
        .child(folder(40.0, top, bottom, back, Some(mark), p))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(text(label).font(TILE_TEXT).color(p.text).min_w(0.0).truncate())
                .child(
                    text("Stored locally")
                        .font(CAPTION)
                        .color(p.tertiary)
                        .min_w(0.0)
                        .truncate(),
                )
                .child(ico(p, Ico::Pin, 9.0, p.tertiary)),
        )
        .on_press_tx(move |s: &mut App, tx: &mut Tx| {
            navigate(s, nav);
            tx.instant();
        })
}

/// The window's width in points, measured on the last frame, or the size a
/// window opens at before the first frame has measured anything.
fn window_width(s: &App) -> f32 {
    let window = s.rect_window.get()[2];
    // A minimised window reports the sliver it collapsed to, and a frame drawn
    // from that measurement lays the whole page out for 160 points wide. Below
    // the smallest window this can be, the measurement is not the window.
    if window < MIN_W * 0.5 {
        1076.0
    } else {
        window
    }
}

/// How wide the rail is for the window as it is.
///
/// A narrow window gives the room to the list instead: a rail that keeps its
/// width when there is no width to spare leaves the folder it lists unusable.
fn rail_width(s: &App) -> f32 {
    let window = window_width(s);
    s.rail_w.min((window * 0.45).max(96.0))
}

/// The room the body has, in points. Before the first frame has measured the
/// window this answers the size a window opens at, so the first frame is laid
/// out for something rather than for nothing.
fn body_width(s: &App) -> f32 {
    // The rail's own padding comes off with its width, or a page laid out to
    // exactly this would end a few points past the edge.
    (window_width(s) - rail_width(s) - 8.0).max(160.0)
}

/// Whether the window is narrow enough that the command bar's words will not
/// fit: the row of labelled buttons needs about 700 points.
fn narrow(s: &App) -> bool {
    window_width(s) < 700.0
}

/// Whether it is narrow enough that the file-operation buttons will not fit
/// either, and have to make do with the context menu and the keyboard.
fn tight(s: &App) -> bool {
    window_width(s) < 560.0
}

fn quick_access_content(s: &App, p: Paint) -> El {
    let tiles = [
        ("Desktop", Ico::Desktop, "#2bbad8", "#046cbd", "#0a5a9e", 3usize),
        ("Downloads", Ico::Downloads, "#2bc79a", "#0e9f76", "#0b7a5a", 4),
        ("Documents", Ico::Documents, "#b9c9d9", "#8fa6bc", "#7488a0", 5),
        ("Pictures", Ico::Pictures, "#2bb3e8", "#0e7fc4", "#0a6298", 6),
        ("Music", Ico::Music, "#f2a06b", "#e06a3c", "#b8542e", 7),
        ("Videos", Ico::Videos, "#a86fe8", "#7b3fd0", "#6230a8", 8),
    ];
    // The tiles wrap to however many fit, rather than three to a line: a narrow
    // window used to push the third one past the edge of the window.
    let mut line = row().w_full().flex_wrap().justify_center().gap(12.0);
    for (label, mark, top, bottom, back, nav) in tiles {
        line = line.child(quick_tile(s, p, label, mark, top, bottom, back, nav));
    }
    let grid = col().w_full().pt(10.0).gap(6.0).child(line);
    let recent_on = s.quick_access_tab == 0;
    // The pills fill with accent, which is light in dark mode, so their ink is
    // picked against it rather than taken from accent_ink.
    let pill_ink = theme::contrast_ink(p.accent);
    let pills = row()
        .w_full()
        .pt(14.0)
        .px(16.0)
        .gap(8.0)
        // One line where there is room, two where there is not: a row that
        // could not wrap held the whole page wider than a narrow window.
        .flex_wrap()
        .items_center()
        .child(ico(p, Ico::ChevronDown, 10.0, p.secondary))
        .child(
            row()
                .h(30.0)
                .px(14.0)
                .radius(15.0)
                .fill(if recent_on { p.accent } else { p.pill_off })
                .hover(p.hover)
                .gap(7.0)
                .items_center()
                .child(ico(p, Ico::Clock, 14.0, if recent_on { pill_ink } else { p.secondary }))
                .child(text("Recent").font(UI_TEXT).color(if recent_on { pill_ink } else { p.text }))
                .on_press(|s: &mut App| {
                    if s.quick_access_tab != 0 {
                        s.quick_access_tab = 0;
                        clear_selection(s);
                        s.marquee_rects.borrow_mut().clear();
                    }
                }),
        )
        .child(
            row()
                .h(30.0)
                .px(14.0)
                .radius(15.0)
                .fill(if recent_on { p.pill_off } else { p.accent })
                .hover(p.hover)
                .gap(7.0)
                .items_center()
                .child(ico(p, Ico::Star, 14.0, if recent_on { p.secondary } else { pill_ink }))
                .child(text("Favorites").font(UI_TEXT).color(if recent_on { p.text } else { pill_ink }))
                .on_press(|s: &mut App| {
                    if s.quick_access_tab != 1 {
                        s.quick_access_tab = 1;
                        clear_selection(s);
                        s.marquee_rects.borrow_mut().clear();
                    }
                }),
        );
    let mut table = col().w_full().pt(14.0);
    if recent_on {
        // The name takes whatever the other two leave, and the two after it give
        // room first: a long name used to be drawn past its own column, over the
        // date beside it.
        let room = content_width(s);
        let date_w = if narrow(s) { 120.0 } else { 240.0 };
        let activity_w = if room > 780.0 { 160.0 } else { 0.0 };
        let name_w = (room - date_w - activity_w - 32.0).max(60.0);
        let mut columns = vec![("Name", name_w), ("Date modified", date_w)];
        if activity_w > 0.0 {
            columns.push(("Activity", activity_w));
        }
        table = table.child(column_header(
            p,
            &columns,
            false,
            false,
        ));
        if s.entries.is_empty() {
            table = table.child(
                col()
                    .w_full()
                    .h(110.0)
                    .center()
                    .child(ico(p, Ico::Clock, 28.0, p.disabled))
                    .child(text("No recent files yet").font(CAPTION).color(p.tertiary)),
            );
        }
        for (row_idx, &ei) in s.visible.iter().enumerate() {
            let e = &s.entries[ei];
            let selected = is_selected(s, ei);
            let mut row = row()
                .w_full()
                .h(46.0)
                .items_center()
                .fill(if selected { p.row_sel } else { Color::TRANSPARENT })
                .hover(p.hover)
                .child(
                    row()
                        .w(name_w)
                        .min_w(0.0)
                        .pl(16.0)
                        .gap(10.0)
                        .items_center()
                        .child(entry_icon(s, e, p, 24.0))
                        .child(
                            col()
                                .grow(1.0)
                                .min_w(0.0)
                                .gap(1.0)
                                .child(
                                    text(e.name.as_str())
                                        .font(ROW_TEXT)
                                        .color(p.text)
                                        .min_w(0.0)
                                        .truncate(),
                                )
                                .child(text(e.type_label.as_str()).font(CAPTION).color(p.tertiary)),
                        ),
                )
                .child(
                    col()
                        .w(date_w)
                        .min_w(0.0)
                        .pl(12.0)
                        .child(
                            text(e.modified.as_str())
                                .font(ROW_TEXT)
                                .color(p.secondary)
                                .min_w(0.0)
                                .truncate(),
                        ),
                )
                .child(col().w(activity_w));
            row = row
                .on_press_tx(move |st: &mut App, tx: &mut Tx| click_select(st, ei, tx.mods()))
                .on_drag(move |st: &mut App, d: &mut rune::Drag, tx: &mut Tx| row_drag(st, row_idx, ei, d, tx))
                .on_double_press(move |st: &mut App| {
                    select_entry(st, ei);
                    open_recent(st, ei);
                })
                .on_secondary_press(move |st: &mut App, at: rune::PointerPress, _tx: &mut Tx| {
                    if !is_selected(st, ei) {
                        select_entry(st, ei);
                    }
                    st.menu = Some(Menu::Context { scope: CtxScope::Item, target: ei, x: at.x, y: at.y });
                });
            table = table.child(os_drag_source(marquee_track(row, row_idx), ei));
        }
    } else if s.favorites.is_empty() {
        table = table.child(
            col()
                .w_full()
                .h(120.0)
                .center()
                .child(ico(p, Ico::Star, 28.0, p.disabled))
                .child(text("No favorites yet").font(CAPTION).color(p.tertiary)),
        );
    } else {
        table = table.child(column_header(
            p,
            &[("Name", 440.0), ("Location", 240.0), ("", 160.0)],
            false,
            false,
        ));
        for (fi, fav) in s.favorites.iter().enumerate() {
            let (name, parent) = if cloud::is_cloud(fav) {
                (cloudui::display_name(s, fav), cloudui::display_parent(s, fav))
            } else {
                let parent = Path::new(fav).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
                (path_name(fav), parent)
            };
            let is_dir = Path::new(fav).is_dir();
            let open = fav.clone();
            table = table.child(
                row()
                    .w_full()
                    .h(40.0)
                    .items_center()
                    .hover(p.hover)
                    .child(
                        row()
                            .w(440.0)
                            .pl(16.0)
                            .gap(10.0)
                            .items_center()
                            .child(ico(p, Ico::Star, 16.0, p.accent))
                            .child(text(name.as_str()).font(ROW_TEXT).color(p.text).truncate()),
                    )
                    .child(
                        col()
                            .w(240.0)
                            .pl(12.0)
                            .child(text(parent.as_str()).font(CAPTION).color(p.tertiary).truncate()),
                    )
                    .on_press(move |s: &mut App| {
                        if cloud::is_cloud(&open) {
                            return cloudui::open_saved(s, &open);
                        }
                        if is_dir {
                            go(s, PathBuf::from(&open));
                        }
                    })
                    .on_secondary_press(move |s: &mut App, at: rune::PointerPress, _tx: &mut Tx| {
                        s.menu = Some(Menu::Context { scope: CtxScope::Favorite, target: fi, x: at.x, y: at.y });
                    }),
            );
        }
    }
    col()
        .key("home")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .fill(content_fill(s, p.content))
        .child(
            row()
                .w_full()
                .h(34.0)
                .px(16.0)
                .gap(6.0)
                .items_center()
                .child(ico(p, Ico::ChevronDown, 10.0, p.secondary))
                .child(text("Quick access").font(TILE_TEXT).color(p.text)),
        )
        .child(grid)
        .child(pills)
        .child(table)
}

fn this_pc_content(s: &App, p: Paint) -> El {
    let mut list = col()
        .key("thispc")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .fill(content_fill(s, p.content))
        .px(16.0)
        .pt(8.0)
        .child(
            row()
                .w_full()
                .h(30.0)
                .gap(6.0)
                .items_center()
                .child(ico(p, Ico::ChevronDown, 10.0, p.secondary))
                .child(text("Devices and drives").font(TILE_TEXT).color(p.text)),
        );
    if s.volumes.is_empty() {
        return list.child(
            col()
                .w_full()
                .h(120.0)
                .center()
                .child(ico(p, Ico::Info, 28.0, p.disabled))
                .child(text("No devices found").font(CAPTION).color(p.tertiary)),
        );
    }
    for (vi, volume) in s.volumes.iter().enumerate() {
        let selected = s.volumes_selected == Some(vi);
        let title = volume.title();
        let space = volume.space_label();
        let used = volume.used_fraction();
        let ejectable = volume.is_ejectable();
        let mut card = row()
            .key(format!("drop-vol-{vi}"))
            .on_drop_files(move |s: &mut App, files, tx: &mut Tx| {
                let t = s.volumes.get(vi).map(|v| DropTarget::Folder(v.path.clone()));
                take_drop(s, t, files, tx);
            })
            // A share of a narrow page, as the Quick Access tiles take: a fixed
            // card was wider than the page it sat on.
            .w(300.0_f32.min((content_width(s) - 48.0).max(180.0)))
            .h(64.0)
            .radius(4.0)
            .px(8.0)
            .gap(10.0)
            .items_center()
            .fill(if selected || drop_hot(s, &format!("drop-vol-{vi}")) { p.row_sel } else { Color::TRANSPARENT })
            .hover(p.hover)
            .child(drive_glyph(p, 40.0))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(4.0)
                    .child(
                        text(title.as_str())
                            .font(ROW_TEXT)
                            .color(p.text)
                            .min_w(0.0)
                            .truncate(),
                    )
                    .child(
                        el().w_full()
                            .h(10.0)
                            .radius(2.0)
                            .fill(c("#e6e6e6"))
                            .child(el().w_frac(used).h_full().radius(2.0).fill(c("#0070cb"))),
                    )
                    .child(text(space.as_str()).font(CAPTION).color(p.tertiary)),
            );
        if ejectable {
            card = card.child(
                el().key(format!("eject-{vi}"))
                    .size(28.0, 28.0)
                    .radius(4.0)
                    .hover(p.hover)
                    .center()
                    .help("Eject")
                    .child(ico(p, Ico::Eject, 14.0, p.secondary))
                    .on_press({
                        let path = volume.path.clone();
                        let title = title.clone();
                        move |s: &mut App| match volumes::eject(&path) {
                            Ok(()) => {
                                s.notice = format!("{title} ejected");
                                refresh_volumes(s);
                            }
                            Err(e) => s.notice = e,
                        }
                    }),
            );
        }
        let open = volume.path.clone();
        card = card
            .on_press(move |s: &mut App| s.volumes_selected = Some(vi))
            .on_double_press(move |s: &mut App| go(s, open.clone()))
            .on_secondary_press(move |s: &mut App, at: rune::PointerPress, _tx: &mut Tx| {
                s.volumes_selected = Some(vi);
                s.menu = Some(Menu::Context { scope: CtxScope::Volume, target: vi, x: at.x, y: at.y });
            });
        list = list.child(marquee_track(card, vi));
    }
    list
}

/// The month a photo belongs to, for the Gallery's group headers.
fn month_label(at: Option<i64>) -> String {
    const MONTHS: [&str; 12] = [
        "January", "February", "March", "April", "May", "June", "July", "August", "September",
        "October", "November", "December",
    ];
    let Some(secs) = at else { return "Unknown date".to_string() };
    let (y, m, _, _, _, _) = metadata::local_civil(secs);
    format!("{} {}", MONTHS[m.saturating_sub(1).min(11) as usize], y)
}

/// Walk a folder for images, newest first, bounded so a large library cannot
/// stall the view. Dot-folders are skipped.
fn sweep_images(root: &Path, limit: usize, max_depth: usize) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        if depth > max_depth || out.len() >= limit {
            continue;
        }
        let Ok(reader) = fs::read_dir(&dir) else { continue };
        for item in reader.flatten() {
            if out.len() >= limit {
                break;
            }
            let name = item.file_name().to_string_lossy().into_owned();
            let Ok(meta) = item.metadata() else { continue };
            if meta.is_dir() {
                if !name.starts_with('.') {
                    stack.push((item.path(), depth + 1));
                }
            } else {
                let kind = classify(&name, false);
                if kind != Kind::Image {
                    continue;
                }
                let modified_at = meta.modified().ok().and_then(metadata::system_time_to_secs);
                let modified = modified_at.map(format_time).unwrap_or_default();
                let type_label = type_label_for(&name, false, kind);
                out.push(Entry {
                    name,
                    path: item.path().to_string_lossy().into_owned(),
                    is_dir: false,
                    size: meta.len(),
                    modified,
                    modified_at,
                    type_label,
                    kind,
                    hidden: false,
                    system: false,
                    fixture: false,
                    fixture_size: String::new(),
                });
            }
        }
    }
    out.sort_by(|a, b| b.modified_at.cmp(&a.modified_at));
    out
}

/// The Pictures library the Gallery is drawn from: wherever this machine keeps
/// it, since a redirected or moved Pictures is still the Gallery's.
fn gallery_folder() -> Option<PathBuf> {
    let home = home_dir()?;
    known::folder(&home, "Pictures")
}

/// Re-read the Pictures library into the Gallery's entries.
fn refresh_gallery(s: &mut App) {
    let Some(pictures) = gallery_folder() else { return };
    let path_of = |i: usize| s.entries.get(i).map(|e| e.path.clone());
    let sel_paths: Vec<String> = s.selected.iter().filter_map(|&i| path_of(i)).collect();
    let foc_path = s.focused.and_then(path_of);
    let anc_path = s.anchor.and_then(path_of);
    s.entries = sweep_images(&pictures, 4000, 8);
    s.visible = (0..s.entries.len()).collect();
    s.count = s.entries.len();
    s.count_override = Some(s.count);
    s.groups.clear();
    s.marquee_rects.borrow_mut().clear();
    remap_selection_by_path(s, &sel_paths, foc_path.as_deref(), anc_path.as_deref());
}

/// Open the Gallery: the Pictures library as a photo grid. A re-click is a
/// no-op, as with the other places.
fn go_gallery(s: &mut App) {
    s.menu = None;
    s.address_edit = None;
    if s.view == View::Gallery {
        return;
    }
    // Pictures is wherever this machine keeps it: a redirected or moved
    // Pictures library is still the Gallery's.
    let Some(pictures) = gallery_folder() else {
        s.notice = "Pictures is not available here".into();
        return;
    };
    s.history.push(spot_of(s));
    s.forward.clear();
    show_gallery(s, pictures);
}

/// Draw the Gallery from `pictures`, which opening it and a step back to it
/// share.
fn show_gallery(s: &mut App, pictures: PathBuf) {
    s.root = pictures;
    s.view = View::Gallery;
    s.tab = "Gallery".into();
    s.crumbs = vec!["Gallery".into()];
    s.search = "Search Gallery".into();
    s.contextual = true;
    s.groups.clear();
    clear_selection(s);
    s.notice.clear();
    s.search_edit.text.clear();
    s.menu = None;
    s.keep_order = false;
    s.count_override = None;
    refresh_gallery(s);
}

/// One photo in the Gallery grid.
fn gallery_cell(s: &App, i: usize, p: Paint) -> El {
    let (ei, e) = display_entry(s, i);
    let selected = is_selected(s, ei);
    os_drag_source(marquee_track(
        col()
            .key(format!("gcell-{i}"))
            .on_drag(move |s: &mut App, d: &mut rune::Drag, tx: &mut Tx| row_drag(s, i, ei, d, tx))
            .w(148.0)
            .radius(4.0)
            .fill(if selected { p.row_sel } else { Color::TRANSPARENT })
            .hover(p.hover)
            .px(4.0)
            .py(4.0)
            .gap(4.0)
            .items_center()
            .child(thumb_rect(s, e, p, 140.0, 100.0, 160))
            .child(
                text(e.name.as_str())
                    .font(CAPTION)
                    .color(p.text)
                    .w_full()
                    .align(Align::Center)
                    .max_lines(2),
            )
            .on_press_tx(move |s: &mut App, tx: &mut Tx| click_select(s, ei, tx.mods()))
            .on_double_press(move |s: &mut App| {
                select_entry(s, ei);
                open_selected(s);
            })
            .on_secondary_press(move |s: &mut App, at: rune::PointerPress, _tx: &mut Tx| {
                if !is_selected(s, ei) {
                    select_entry(s, ei);
                }
                s.menu = Some(Menu::Context { scope: CtxScope::Item, target: ei, x: at.x, y: at.y });
            }),
        i,
    ), ei)
}

/// The Gallery: the Pictures library as a date-grouped photo grid.
fn gallery_content(s: &App, p: Paint) -> El {
    let mut out = col()
        .key("gallery")
        .min_h(0.0)
        .w_full()
        .fill(content_fill(s, p.content))
        .pb(16.0);
    let len = display_len(s);
    if len == 0 {
        out = out.child(
            col()
                .w_full()
                .h(160.0)
                .center()
                .child(ico(p, Ico::Pictures, 30.0, p.disabled))
                .child(text("No pictures found").font(CAPTION).color(p.tertiary)),
        );
    }
    let mut month = String::new();
    let mut cells: Vec<El> = Vec::new();
    for i in 0..len {
        let this = month_label(display_entry(s, i).1.modified_at);
        if this != month {
            if !cells.is_empty() {
                out = out.child(
                    row().w_full().flex_wrap().gap(4.0).px(16.0).children(cells.drain(..)),
                );
            }
            out = out.child(
                text(this.as_str())
                    .font(TILE_TEXT)
                    .color(p.text)
                    .px(16.0)
                    .pt(14.0),
            );
            month = this;
        }
        cells.push(gallery_cell(s, i, p));
    }
    if !cells.is_empty() {
        out = out.child(row().w_full().flex_wrap().gap(4.0).px(16.0).pt(4.0).children(cells));
    }
    scrollable(s, p, out)
}

/// Per-type facts for one item, memoised by path. Reading a file for its
/// dimensions or its word count is cheap once and far too much per frame.
fn preview_facts(s: &App, entry: &Entry) -> Vec<metadata::Fact> {
    let key = entry.path.clone();
    if let Some((cached, facts)) = s.preview_facts.borrow().as_ref()
        && *cached == key
    {
        return facts.clone();
    }
    let facts =
        metadata::describe(Path::new(&entry.path), entry.is_dir, &entry.type_label).extra;
    *s.preview_facts.borrow_mut() = Some((key, facts.clone()));
    facts
}

fn preview_pane(s: &App, p: Paint) -> El {
    let inner = if s.view == View::ThisPc {
        let title = s
            .volumes_selected
            .and_then(|i| s.volumes.get(i))
            .map(|v| v.title())
            .unwrap_or_else(|| "This PC".to_string());
        col()
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .fill(p.content)
            .child(
                col()
                    .w_full()
                    .h(210.0)
                    .fill(p.thumb_bg)
                    .center()
                    .child(ico(p, Ico::Monitor, 92.0, p.accent_fill)),
            )
            .child(
                col()
                    .w_full()
                    .px(24.0)
                    .pt(20.0)
                    .gap(16.0)
                    .child(text(title.as_str()).font(TILE_TEXT).color(p.text))
                    .child(
                        row()
                            .w_full()
                            .radius(4.0)
                            .border(p.hair, p.line)
                            .px(12.0)
                            .py(14.0)
                            .gap(10.0)
                            .items_center()
                            .child(ico(p, Ico::Info, 16.0, p.secondary))
                            .child(
                                text("Select a device to see its free space, or eject a removable one.")
                                    .font(CAPTION)
                                    .color(p.secondary)
                                    .grow(1.0)
                                    .min_w(0.0)
                                    .max_lines(3),
                            ),
                    ),
            )
    } else {
        let e = s.selected.first().and_then(|&i| s.entries.get(i)).or_else(|| s.entries.first());
        let name = e.map(|x| x.name.as_str()).unwrap_or("");
        let thumb = match e {
            Some(entry) if previewable(entry) => {
                let img = entry_thumb(s, entry, 320);
                col()
                    .w_full()
                    .h(210.0)
                    .fill(p.thumb_bg)
                    .center()
                    .child(el().size(PREVIEW_W - 2.0, 210.0).pixels_fit(img.pixels(), SurfaceFit::Fit))
            }
            Some(entry) if entry.kind == Kind::Image && entry.fixture => {
                let at = ["095523", "103957", "104522", "111606", "111619"]
                    .iter()
                    .position(|t| entry.name.ends_with(t))
                    .unwrap_or(0);
                col()
                    .w_full()
                    .h(210.0)
                    .fill(p.thumb_bg)
                    .center()
                    .child(screenshot_thumb(at, PREVIEW_W - 2.0, 210.0))
            }
            Some(entry) => col()
                .w_full()
                .h(210.0)
                .fill(p.thumb_bg)
                .center()
                .child(entry_icon(s, entry, p, 64.0)),
            None => col().w_full().h(210.0).fill(p.thumb_bg),
        };
        // A Gallery photo belongs to its own folder, not to the Gallery.
        let location = if s.view == View::Gallery {
            e.and_then(|x| Path::new(&x.path).parent())
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default()
        } else {
            s.crumbs.join(" / ")
        };
        let mut details = col()
            .w_full()
            .px(24.0)
            .pt(18.0)
            .gap(10.0)
            .child(text("Details").font(TILE_TEXT).color(p.text));
        let mut rows: Vec<(String, String)> = vec![
            ("Type".to_string(), e.map(|x| x.type_label.clone()).unwrap_or_default()),
            ("Size".to_string(), e.map(|x| x.size_label()).unwrap_or_default()),
            ("File location".to_string(), location),
            ("Date modified".to_string(), e.map(|x| x.modified.clone()).unwrap_or_default()),
        ];
        // The same per-type facts the Properties dialog shows, so the pane says
        // what a file is without opening anything.
        if let Some(entry) = e {
            rows.extend(preview_facts(s, entry));
        }
        for (k, v) in &rows {
            details = details.child(
                row()
                    .w_full()
                    .gap(8.0)
                    .items_center()
                    .child(col().w(96.0).child(text(k.as_str()).font(CAPTION).color(p.tertiary)))
                    .child(
                        text(v.as_str())
                            .font(CAPTION)
                            .color(p.secondary)
                            .grow(1.0)
                            .min_w(0.0)
                            .align(Align::End)
                            .truncate(),
                    ),
            );
        }
        col()
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .fill(p.content)
            .child(thumb)
            .child(
                col()
                    .w_full()
                    .px(24.0)
                    .pt(18.0)
                    .gap(12.0)
                    .child(
                        row()
                            .w_full()
                            .gap(10.0)
                            .items_center()
                            .child(ico(p, Ico::Pictures, 22.0, p.secondary))
                            .child(
                                text(name)
                                    .font(TextStyle::new(13.0, 600.0).lh(18.0))
                                    .color(p.text)
                                    .grow(1.0)
                                    .min_w(0.0)
                                    .max_lines(2),
                            ),
                    )
                    .child(
                        row()
                            .h(30.0)
                            .px(10.0)
                            .radius(4.0)
                            .fill(p.pill_off)
                            .hover(p.hover)
                            .gap(8.0)
                            .items_center()
                            .child(ico(p, Ico::ShareSmall, 14.0, p.accent))
                            .child(text("Share").font(CAPTION).color(p.text))
                            .on_press(|s: &mut App| {
                                s.notice = "Share is not implemented in this slice".into();
                            }),
                    ),
            )
            .child(details)
    };
    row()
        .key("preview")
        .w(preview_width(s))
        .h_full()
        .fill(content_fill(s, p.content))
        .child(el().w(p.hair).h_full().fill(p.line))
        .child(inner)
}

fn files_list(s: &App, p: Paint) -> El {
    col()
        .key("content")
        .grow(1.0)
        .min_h(0.0)
        // Not `w_full`: beside the rail, that asks for the whole window's width
        // and pushes the list past the right edge.
        .min_w(0.0)
        .fill(content_fill(s, p.content))
        .on_secondary_press(|s: &mut App, at: rune::PointerPress, _tx: &mut Tx| {
            s.menu = Some(Menu::Context { scope: CtxScope::Background, target: 0, x: at.x, y: at.y });
        })
        .child(if s.mode == Mode::Details {
            details_header(s, p)
        } else {
            el().w_full().h(p.hair)
        })
        .child(el().w_full().h(p.hair).fill(p.line))
        .child(match s.mode {
            Mode::Details => details_rows(s, p),
            Mode::List => list_rows(s, p),
            Mode::Tiles => tiles_rows(s, p),
            Mode::Grid => grid_rows(s, p),
        })
        .child(quick_filter_bar(s, p))
}

fn content(s: &App, p: Paint) -> El {
    // Search results render as a file list whichever place is active.
    let main = if s.searching {
        files_list(s, p)
    } else {
        match s.view {
            View::QuickAccess => quick_access_content(s, p),
            View::ThisPc => this_pc_content(s, p),
            View::Gallery => gallery_content(s, p),
            View::RecycleBin => files_list(s, p),
            View::Cloud => cloudui::page(s, p),
            View::Remote => cloudui::remote_content(s, p),
            View::Files => files_list(s, p),
        }
    };
    // While a flyout or context menu is open, the work area is inert: a row or
    // rail item behind the menu neither takes the press nor lights up. The top
    // bar stays live, so its buttons still switch or close the menu in one press.
    let inert = s.menu.is_some();
    let mut body = row().key("body").w_full().grow(1.0).min_h(0.0);
    if s.nav_open {
        let rail = nav_rail(s, p);
        body = body.child(if inert { rail.inert() } else { rail });
    }
    body = body.child(if inert { main.inert() } else { main });
    if preview_shown(s) {
        let pane = preview_pane(s, p);
        body = body.child(if inert { pane.inert() } else { pane });
    }
    if inert {
        body = body.child(
            el()
                .key("menu-scrim")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .fill(Color::TRANSPARENT)
                .on_press(|s: &mut App| s.menu = None)
                .on_secondary_press(|s: &mut App, at: rune::PointerPress, _tx: &mut Tx| {
                    // A right-click on another item moves the open menu to it,
                    // as a fresh right-click would.
                    let (scope, target) = context_target_at(s, at.x, at.y);
                    match scope {
                        CtxScope::Item if !is_selected(s, target) => select_entry(s, target),
                        CtxScope::Volume => s.volumes_selected = Some(target),
                        _ => {}
                    }
                    s.menu = Some(Menu::Context { scope, target, x: at.x, y: at.y });
                }),
        );
    }
    body
}

/// How wide the preview pane is, which is its own width unless the window is too
/// narrow to give it that.
fn preview_width(s: &App) -> f32 {
    PREVIEW_W.min(body_width(s) * 0.45).max(150.0)
}

/// Whether the details pane is drawn at all: a window too narrow to hold both
/// the list and the pane shows the list, as there is nowhere to put the pane.
fn preview_shown(s: &App) -> bool {
    // The pane needs its own width and the page beside it needs a usable one; a
    // window that cannot give both shows the page, which is what the person is
    // reading, and the pane comes back when there is room for it again.
    s.preview && s.view != View::Cloud && body_width(s) >= 700.0
}

/// The room the page on screen has beside the rail and, when it is drawn, the
/// details pane.
fn content_width(s: &App) -> f32 {
    let pane = if preview_shown(s) { preview_width(s) } else { 0.0 };
    (body_width(s) - pane).max(80.0)
}

fn body(s: &App, p: Paint) -> El {
    content(s, p)
}

fn status_bar(s: &App, p: Paint) -> El {
    let bar = row()
        .key("status")
        .w_full()
        .h(STATUS_H)
        .fill(if os_backdrop_active(s) {
            p.status.alpha((chrome_alpha(s) + 0.08).min(0.95))
        } else {
            p.status
        })
        .px(12.0)
        .gap(8.0)
        .items_center();

    // A running transfer takes the bar: label, progress, percent, speed and cancel.
    if let Some(t) = &s.transfer {
        let frac = if t.total_bytes > 0 {
            (t.done_bytes as f64 / t.total_bytes as f64).min(1.0) as f32
        } else if t.total > 0 {
            (t.done as f32 / t.total as f32).min(1.0)
        } else {
            0.0
        };
        let pct = (frac * 100.0).floor().min(100.0) as u32;
        let speed = if t.speed_bps >= 1.0 {
            format!(" · {}/s", format_size(t.speed_bps.round() as u64))
        } else {
            String::new()
        };
        let readout = if t.total > 0 {
            format!("{pct}% ({} of {}){speed}", t.done.min(t.total), t.total)
        } else {
            format!("{pct}%{speed}")
        };
        let label = if t.stopping { "Stopping".to_string() } else { format!("{} {}", t.label, t.name) };
        let cancel_label = if t.stopping { "Stopping…" } else { "Cancel" };
        return bar
            .child(el().size(7.0, 7.0).radius(4.0).fill(p.accent))
            .child(text(label.as_str()).font(CAPTION).color(p.secondary).w(240.0).truncate())
            .child(
                el().w(160.0).h(6.0).radius(3.0).fill(p.line)
                    .child(el().w_frac(frac).h_full().radius(3.0).fill(p.accent_fill)),
            )
            .child(text(readout.as_str()).font(CAPTION).color(p.secondary))
            .child(
                row().h(18.0).px(8.0).radius(3.0).hover(p.hover).center()
                    .child(text(cancel_label).font(CAPTION).color(p.secondary))
                    .on_press(|s: &mut App| cancel_op(s)),
            )
            .child(el().grow(1.0));
    }

    // While searching, the count that matters is matches, and the walk reports
    // how much of the tree it has examined.
    if s.searching {
        let results = format!(
            "{} {}{}",
            s.search_matched,
            if s.search_matched == 1 { "result" } else { "results" },
            if s.search_truncated { " (showing the best)" } else { "" }
        );
        let elapsed = if s.search_elapsed < 1 { "<1 ms".to_string() } else { format!("{} ms", s.search_elapsed) };
        return bar
            .child(text(results.as_str()).font(CAPTION).color(p.secondary))
            .child(el().w(p.hair).h(12.0).fill(p.line))
            .child(if s.search_scanned > 0 {
                text(format!("{} examined", s.search_scanned)).font(CAPTION).color(p.tertiary)
            } else {
                text("").font(CAPTION)
            })
            .child(el().grow(1.0))
            .child(if s.search_busy {
                row().gap(6.0).items_center()
                    .child(el().size(7.0, 7.0).radius(4.0).fill(p.accent))
                    .child(text("Searching").font(CAPTION).color(p.secondary))
            } else {
                row()
            })
            .child(text(elapsed.as_str()).font(CAPTION).color(p.tertiary));
    }

    // A folder being read says so, and counts up, rather than looking empty.
    let reading = s.scan_rx.is_some() || s.cloud.listing.is_some();
    let progress = if reading && s.scan_seen > 0 {
        format!("Reading folder… {} items", s.scan_seen)
    } else {
        "Reading folder…".to_string()
    };
    let middle = if reading {
        progress.as_str()
    } else if s.notice.is_empty() {
        s.selection_detail.as_str()
    } else {
        s.notice.as_str()
    };
    let filtering = !s.search_edit.text.is_empty() || quick_filter_active(s);
    let elapsed = if s.scan_ms < 1.0 { "<1 ms".to_string() } else { format!("{:.0} ms", s.scan_ms) };
    let toggle = |which: Ico, active: bool, grid: bool| {
        el().size(24.0, 18.0)
            .radius(3.0)
            .fill(if active { p.rail_sel } else { Color::TRANSPARENT })
            .hover(p.hover)
            .center()
            .child(ico(p, which, 13.0, if active { p.text } else { p.tertiary }))
            .on_press(move |s: &mut App| {
                s.mode = if grid { Mode::Grid } else { Mode::Details };
            })
    };
    bar.child(
        text(if reading {
            // The count is unknown until the read finishes.
            String::new()
        } else if s.count == 1 {
            "1 item".to_string()
        } else {
            format!("{} items", s.count)
        })
            .font(CAPTION)
            .color(p.secondary),
    )
    .child(el().w(p.hair).h(12.0).fill(p.line))
    .child(text(middle).font(CAPTION).color(if s.notice.is_empty() { p.secondary } else { p.accent }))
    .child(el().grow(1.0))
    .child(if filtering {
        text(format!("{} shown", s.visible.len())).font(CAPTION).color(p.secondary)
    } else {
        text("").font(CAPTION)
    })
    .child(text(elapsed.as_str()).font(CAPTION).color(p.tertiary))
    .child(
        row()
            .gap(1.0)
            .px(2.0)
            .py(1.0)
            .radius(4.0)
            .border(p.hair, p.line)
            .child(toggle(Ico::Details, s.mode == Mode::Details, false))
            .child(toggle(Ico::Grid, s.mode == Mode::Grid, true)),
    )
}

/// Register the system Segoe UI faces so the shell reads in Explorer's own
/// type rather than Rune's bundled Inter. Rune does not load system fonts, so
/// the bytes are read once and leaked for the process lifetime; when the faces
/// are absent the family list falls back to Inter.
fn load_fonts() -> &'static [&'static [u8]] {
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
    let mut out: Vec<&'static [u8]> = Vec::new();
    for name in ["segoeui.ttf", "seguisb.ttf", "segoeuib.ttf", "segoeuil.ttf", "consola.ttf"] {
        if let Ok(bytes) = fs::read(format!("{windir}\\Fonts\\{name}")) {
            out.push(Box::leak(bytes.into_boxed_slice()));
        }
    }
    Box::leak(out.into_boxed_slice())
}

/// Fit a remembered window size to the screen it will open on: never past the
/// screen, and never below the window's minimum, except where the screen itself
/// is smaller than that minimum, in which case the screen wins.
fn fit_to_screen(saved: (u32, u32), screen: (u32, u32), scale: f32) -> Option<(u32, u32)> {
    if screen.0 == 0 || screen.1 == 0 {
        return None;
    }
    let scale = scale.max(0.5);
    let min_w = ((MIN_W * scale).round() as u32).min(screen.0);
    let min_h = ((MIN_H * scale).round() as u32).min(screen.1);
    Some((saved.0.clamp(min_w, screen.0), saved.1.clamp(min_h, screen.1)))
}

/// Center a window of `size` inside `screen` at `origin` so a large saved
/// window never opens partway offscreen.
fn center_on_screen(size: (u32, u32), origin: (i32, i32), screen: (u32, u32)) -> (i32, i32) {
    let x = origin.0 + (screen.0.saturating_sub(size.0) / 2) as i32;
    let y = origin.1 + (screen.1.saturating_sub(size.1) / 2) as i32;
    (x, y)
}

/// Where a panic is written: `lyre-crash.log` beside the settings, or the
/// temporary folder when the settings have no folder of their own.
fn crash_log_path() -> PathBuf {
    rune::prefs::Prefs::open(PREFS_ID)
        .path()
        .and_then(|file| file.parent().map(|dir| dir.join("lyre-crash.log")))
        .unwrap_or_else(|| std::env::temp_dir().join("lyre-crash.log"))
}

/// Write a panic to a file beside the settings before the window closes.
///
/// A release build is a window, not a console program, so a panic takes the
/// window away and leaves nothing to read: "it just closed" is all anyone can
/// report. The hook keeps the file the next report can name.
fn record_panics() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let place = info
            .location()
            .map(|at| format!("{}:{}", at.file(), at.line()))
            .unwrap_or_else(|| "an unknown place".into());
        let line = format!(
            "lyre {} panicked at {place}\n{info}\n\n",
            env!("CARGO_PKG_VERSION")
        );
        let log = crash_log_path();
        if let Some(dir) = log.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&log) {
            use std::io::Write;
            let _ = file.write_all(line.as_bytes());
        }
        // The debug console still gets it, and the exit status is unchanged.
        previous(info);
    }));
}

/// When the process started, for the timing probe's "since launch" numbers.
static PROCESS_START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

/// Probe: how long a step of startup took, when LYRE_TIMING is set.
fn timing(label: &str, since: std::time::Instant) {
    if std::env::var_os("LYRE_TIMING").is_some() {
        eprintln!("[timing] {label}: {:.1} ms", since.elapsed().as_secs_f64() * 1000.0);
    }
}

/// Release notes for the update dialog's scene, shaped like a real changelog
/// section so the render shows headings, bullets and a body that scrolls.
const UPDATE_SCENE_NOTES: &str = "A release that adds type-to-filter, new files and Set as wallpaper, and fixes freezes after sleep and slow permanent deletes.

### Added

- **Filter a folder by typing.** Typing in a folder opens a floating bar at the bottom of the list and narrows it to names containing the text, with matches highlighted and the first one selected so Enter opens it.
- **New file.** The New menu and the folder background menu can make an empty file as well as a folder.
- **Set as wallpaper.** Right-clicking a PNG, JPEG, BMP, GIF or WebP picture offers `Set as wallpaper`, on Windows, macOS and most Linux desktops.

### Fixed

- **Freezes and crashes after sleep.** Lyre now recovers when Windows resets or removes the graphics device during sleep, instead of freezing on stale pixels or crashing.
- **Permanent delete and Empty Recycle Bin.** Both run in the background with progress and can be cancelled. See [docs/cloud.md](docs/cloud.md) for drives.
- **Title bar on Windows.** The native title bar no longer appears above the tab strip.";

/// A Lyre window under `key`. `state` is the window's own state when it is
/// built already (a tab dragged out of another window); without it the
/// launch's folder opens. `position` and `size` are physical pixels.
fn lyre_window(
    key: String,
    state: Option<App>,
    position: Option<(i32, i32)>,
    size: Option<(u32, u32)>,
    picking: bool,
) -> rune::WindowSpec<App> {
    let (wants_transparent, startup_backdrop, startup_dark) = startup_backdrop_prefs();
    let startup_transparent = wants_transparent || cfg!(target_os = "macos");
    let app = rune::App::new(app_spec())
        .turn_scope(enter_window, |_: &mut App| {})
        .on_focus(window_focused)
        .on_close(window_closed)
        .on_reopen(reopened)
        .on_open_files(files_opened);
    let mut window = WindowSpec::from_app(key.clone(), app);
    if let Some(state) = state {
        window = window.state(state);
    }
    // macOS rounds a transparent borderless window through Rune's own corner
    // radius; Windows rounds through DWM in frame::install; Linux leaves the
    // corners to the compositor.
    let window = window.configured_options(
        WindowOptions {
            borderless: true,
            resizable: true,
            position,
            min_size: Some((MIN_W, MIN_H)),
            physical_size: size,
            transparent: startup_transparent,
            ..Default::default()
        }
        .macos(rune::MacWindowOptions::default().corner_radius(8.0)),
    );
    // The folder watch rescan lands on a worker thread; this handle is how
    // it wakes the event loop without any polling timer on the UI side.
    let app_handle = window.app.handle();
    multiwin::register(&key, app_handle.clone());
    let wake = app_handle.clone();
    // The window's drop target is registered when the native window exists,
    // which may come before or after this update reaches the state, so the
    // channel is made here and each side takes its end.
    let (drops, drops_rx) = std::sync::mpsc::channel::<osdrag::OsDragMsg>();
    let drops_for_state = drops.clone();
    let key_for_state = key.clone();
    app_handle.update(move |s: &mut App, _tx: &mut Tx| {
        s.waker = Some(std::sync::Arc::new(move || wake.wake()));
        s.startup_transparent = startup_transparent;
        s.applied_backdrop = Some((startup_backdrop, startup_dark));
        s.window_key = key_for_state;
        s.osdrop_tx = drops_for_state;
        s.osdrop_rx = Some(drops_rx);
        frame::enter(&s.window_key);
    });
    window.on_created(move |handle| {
        frame::install(&handle, Some(drops));
        frame::enter(handle.key());
        frame::apply_backdrop_to(&handle, startup_backdrop, startup_dark);
        if picking && let Some(hwnd) = frame::hwnd() {
            picker::attach_window(hwnd);
        }
        multiwin::attach(&key, handle);
    })
}

/// Each turn of a window acts on that window's frame (`frame::enter`).
fn enter_window(s: &mut App) {
    frame::enter(&s.window_key);
}

fn window_focused(s: &mut App, focused: bool, _tx: &mut Tx) {
    if focused {
        multiwin::focused(&s.window_key);
    }
}

fn window_closed(s: &mut App, _tx: &mut Tx) {
    multiwin::hover(None);
    multiwin::closed(&s.window_key);
    frame::forget(&s.window_key);
}

/// Lyre was launched again while it runs (Windows, Linux), or reopened from the
/// Dock (macOS). The window used last takes the folders the launches handed
/// over, each as a tab, and a launch with no folder (Win+E, the Start menu)
/// opens a new tab there. False lets Rune bring that window forward.
fn reopened(s: &mut App, _visible: bool, _tx: &mut Tx) -> bool {
    if !multiwin::is_front(&s.window_key) || s.pick.is_some() {
        return false;
    }
    let handed = instance::take_handed();
    if handed.is_empty() {
        // A Dock click on macOS is not a launch: it only brings Lyre forward.
        if cfg!(any(target_os = "windows", target_os = "linux")) {
            new_tab(s);
        }
    } else {
        open_folder_tabs(s, handed);
    }
    false
}

/// Folders the system opened with Lyre (Linux's `file://` launches, macOS's
/// Finder): each becomes a tab in the window used last.
fn files_opened(s: &mut App, paths: &[PathBuf], _tx: &mut Tx) {
    let mut folders: Vec<PathBuf> = paths
        .iter()
        .filter_map(|path| if path.is_dir() { Some(path.clone()) } else { path.parent().map(Path::to_path_buf) })
        .collect();
    // The launch that started this process is already showing its folder.
    if let Some(launched) = s.launch_folder.take()
        && let Some(at) = folders.iter().position(|f| instance::same_folder(f, &launched))
    {
        folders.remove(at);
    }
    if folders.is_empty() || s.pick.is_some() {
        return;
    }
    if multiwin::is_front(&s.window_key) {
        open_folder_tabs(s, folders);
    } else {
        multiwin::open_in_front(folders);
    }
}

/// Open each folder in a tab of its own, the last one showing.
fn open_folder_tabs(s: &mut App, folders: Vec<PathBuf>) {
    for folder in folders {
        new_tab(s);
        let folder = link_target_to_read(&folder).unwrap_or(folder);
        go(s, folder);
    }
}

/// Another window saved settings: read them again, keeping this window's own
/// size, which is not shared (each window would keep writing its own back).
fn reload_prefs(s: &mut App) {
    let size = s.window_settled;
    load_prefs(s);
    s.window_settled = size;
    s.prefs_sig = prefs_signature(s);
}

/// The fonts every window draws with, read once.
static FONTS: std::sync::OnceLock<&'static [&'static [u8]]> = std::sync::OnceLock::new();

/// What every Lyre window is: its scenes, view, input hooks and fonts.
fn app_spec() -> AppSpec<App> {
AppSpec::<App> {
    scenes: &[
        ("dark", |s| {
            s.dark = true;
            load(s, Fixture::Downloads);
        }),
        ("light", |s| {
            s.dark = false;
            load(s, Fixture::Downloads);
        }),
        ("custom", |s| {
            s.theme = theme::Theme::Custom;
            s.custom = theme::CustomTheme {
                accent: c("#e81123"),
                dark: true,
                surface_tint: 0.08,
                panel_opacity: 0.78,
                blur_radius: 14.0,
                backdrop: theme::BackdropStyle::Opaque,
                corners: theme::CornerStyle::Standard,
                fx_enabled: true,
                fx_frosted: true,
                fx_shadows: true,
                fx_borders: true,
            };
            s.dark = s.custom.dark;
            load(s, Fixture::Downloads);
        }),
        ("custompanel", |s| {
            s.theme = theme::Theme::Custom;
            s.custom = theme::CustomTheme {
                accent: c("#4cc2ff"),
                dark: true,
                surface_tint: 0.10,
                panel_opacity: 0.76,
                blur_radius: 12.0,
                backdrop: theme::BackdropStyle::Mica,
                corners: theme::CornerStyle::Standard,
                fx_enabled: true,
                fx_frosted: true,
                fx_shadows: true,
                fx_borders: true,
            };
            s.dark = s.custom.dark;
            s.custom_hex.text = s.custom.accent_hex();
            s.custom_hex_invalid = false;
            s.custom_open = true;
            load(s, Fixture::Downloads);
        }),
        ("quickaccess", |s| load(s, Fixture::QuickAccess)),
        // The home folder itself, with its own listing and breadcrumbs.
        ("home", |s| open_home(s)),
        ("downloads", |s| load(s, Fixture::Downloads)),
        ("pictures", |s| load(s, Fixture::Screenshots)),
        ("thispc", |s| {
            navigate(s, 9);
            // The reference capture this scene reproduces has the details
            // pane open. The page itself no longer forces it: that is the
            // person's setting, and turning it on for them was the bug.
            s.preview = true;
        }),
        ("recyclebin", |s| open_recycle_bin(s)),
        // The Cloud page with no drives, with a mock drive of each state,
        // the add dialog, the Google guide, and a folder inside a drive.
        ("cloud-empty", |s| cloudui::scene(s, "empty")),
        ("cloud", |s| cloudui::scene(s, "drives")),
        ("cloud-add", |s| cloudui::scene(s, "add")),
        ("cloud-light", |s| {
            s.dark = false;
            cloudui::scene(s, "drives");
        }),
        ("cloud-add-light", |s| {
            s.dark = false;
            cloudui::scene(s, "add");
        }),
        ("cloud-google", |s| cloudui::scene(s, "google")),
        ("cloud-remote", |s| cloudui::scene(s, "remote")),
        ("cloud-files", |s| cloudui::scene(s, "files")),
        ("list", |s| {
            load(s, Fixture::Downloads);
            s.mode = Mode::List;
        }),
        ("tiles", |s| {
            load(s, Fixture::Downloads);
            s.mode = Mode::Tiles;
        }),
        // The type-to-filter bar over a folder narrowed by what was typed.
        // The fixture's authored day groups index the whole list, so they go.
        ("filter", |s| {
            load(s, Fixture::Downloads);
            s.keep_order = false;
            s.groups.clear();
            s.quick_filter = "in".into();
            refresh_visible(s);
            if let Some(&ei) = s.visible.first() {
                select_entry(s, ei);
            }
        }),
        ("menu", |s| {
            load(s, Fixture::Downloads);
            s.menu = Some(Menu::Drop { kind: DropMenu::Sort, x: 336.0, y: 132.0 });
        }),
        ("address", |s| {
            load(s, Fixture::Downloads);
            begin_address_edit(s);
        }),
        ("drag", |s| {
            load(s, Fixture::Downloads);
            s.drag = Some(DragState {
                paths: vec!["a.txt".into(), "b.txt".into()],
                at: (500.0, 300.0),
                shift: false,
                target: Some(DropTarget::Folder(PathBuf::from(&s.entries[2].path))),
                target_key: format!("row:{}", s.entries[2].path),
                mode: fileops::Mode::Copy,
            });
        }),
        ("oshover", |s| {
            load(s, Fixture::Downloads);
            s.os_hover = Some(format!("row:{}", s.entries[2].path));
        }),
        ("crumbmenu", |s| {
            load(s, Fixture::Downloads);
            s.tail_folders = fs::read_dir(&s.root)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.path().is_dir())
                .take(6)
                .map(|e| {
                    (
                        e.file_name().to_string_lossy().into_owned(),
                        e.path().to_string_lossy().into_owned(),
                    )
                })
                .collect();
            s.menu = Some(Menu::Drop { kind: DropMenu::Subfolders, x: 700.0, y: 100.0 });
        }),
        ("favorites", |s| {
            load(s, Fixture::QuickAccess);
            s.quick_access_tab = 1;
            let root = s.root.to_string_lossy().into_owned();
            s.favorites = vec![root.clone(), format!("{}\\src", root)];
            s.pinned = vec![root];
        }),
        ("reading", |s| {
            load(s, Fixture::Downloads);
            // A channel nothing ever answers, so the state is drawn as it
            // looks while a folder is still being read.
            let (_, rx) = std::sync::mpsc::channel();
            s.scan_rx = Some(rx);
            s.scan_seen = 1024;
        }),
        ("customize", |s| {
            load(s, Fixture::Downloads);
            open_customize(s, None, MenuScope::Items);
        }),
        ("context", |s| {
            load(s, Fixture::Downloads);
            s.menu = Some(Menu::Context { scope: CtxScope::Item, target: 0, x: 420.0, y: 200.0 });
        }),
        ("real", |s| {
            s.view = View::Files;
            s.mode = Mode::Details;
        }),
        ("deletedlg", |s| {
            s.view = View::Files;
            s.mode = Mode::Details;
            s.selected = vec![0];
            let paths = selected_paths(s);
            open_dialog(s, Dialog::Delete { permanent: false, paths });
        }),
        ("transfer", |s| {
            s.view = View::Files;
            s.mode = Mode::Details;
            let mut t = Transfer::new("Copying", 10);
            t.name = "ubuntu-24.04.iso".into();
            t.done = 3;
            t.done_bytes = 450;
            t.total_bytes = 1000;
            t.speed_bps = 128.0 * 1024.0 * 1024.0;
            s.transfer = Some(t);
        }),
        ("cut", |s| {
            s.view = View::Files;
            s.mode = Mode::Details;
            if let Some(e) = s.entries.first() {
                s.clipboard = Some((vec![PathBuf::from(&e.path)], fileops::Mode::Cut));
            }
        }),
        ("renamedlg", |s| {
            s.view = View::Files;
            s.mode = Mode::Details;
            if let Some(e) = s.entries.first() {
                let mut edit = TextEdit::default();
                edit.text = e.name.clone();
                open_dialog(s, Dialog::Rename { path: PathBuf::from(&e.path), edit });
            }
        }),
        ("search", |s| {
            s.view = View::Files;
            s.mode = Mode::Details;
            s.searching = true;
            s.search_busy = false;
            s.search_matched = 3;
            s.search_scanned = 128;
            s.search_elapsed = 12;
            s.search_query = "do".into();
            s.search_edit.text = "do".into();
            s.search_hits = s.entries.iter().take(3).enumerate().map(|(i, e)| {
                search::Hit { entry: e.clone(), score: 100 - i as u32, indices: vec![0, 1] }
            }).collect();
        }),
        ("moremenu", |s| {
            s.view = View::Files;
            s.mode = Mode::Details;
            s.menu = Some(Menu::Drop { kind: DropMenu::More, x: 820.0, y: 120.0 });
        }),
        ("defaultdlg", |s| {
            s.view = View::Files;
            open_dialog(s, Dialog::DefaultManager);
        }),
        ("updatedlg", |s| {
            s.view = View::Files;
            s.update_offer = Some(updates::Offer {
                version: "0.3.0".into(),
                current: "0.2.0".into(),
                notes: Some(UPDATE_SCENE_NOTES.into()),
                url: "https://example.invalid/lyre.exe".into(),
                signature: String::new(),
            });
            open_dialog(s, Dialog::Update);
        }),
        ("openwithdlg", |s| {
            s.view = View::Files;
            s.mode = Mode::Details;
            let (path, name) = match s
                .entries
                .iter()
                .find(|e| !e.is_dir && Path::new(&e.path).extension().is_some())
                .or_else(|| s.entries.first())
            {
                Some(e) => (e.path.clone(), e.name.clone()),
                None => (String::new(), String::new()),
            };
            let data = openwith::open_with(&path);
            let selected = data
                .default_app
                .clone()
                .or_else(|| data.apps.first().map(|app| app.id.clone()));
            s.openwith_list = Some(OpenWithList {
                path: path.clone(),
                icons: openwith_icons(&data),
                data: Some(data.clone()),
            });
            open_dialog(s, Dialog::OpenWith {
                path,
                name,
                data: Some(data),
                selected,
                remember: true,
            });
        }),
        // A real folder's first file with an extension, its right-click
        // menu open and the "Open with" submenu showing beside it.
        ("openwithmenu", |s| {
            s.view = View::Files;
            s.mode = Mode::Details;
            let Some(index) = s
                .entries
                .iter()
                .position(|e| !e.is_dir && Path::new(&e.path).extension().is_some())
            else {
                return;
            };
            let path = s.entries[index].path.clone();
            let data = openwith::open_with(&path);
            s.openwith_list = Some(OpenWithList {
                path,
                icons: openwith_icons(&data),
                data: Some(data),
            });
            // Windows' own items would hold the menu back for their read.
            s.shell_menu = false;
            s.menu = Some(Menu::Context { scope: CtxScope::Item, target: index, x: 300.0, y: 120.0 });
            s.openwith_sub = Some((300.0, 120.0));
        }),
        ("marquee", |s| {
            load(s, Fixture::Downloads);
            s.mode = Mode::Details;
            s.groups.clear();
            s.selected = s.visible.iter().take(4).copied().collect();
            s.marquee = Some(Marquee { x0: 16.0, y0: 6.0, x1: 420.0, y1: 118.0, base: Vec::new(), auto_scroll: 0 });
        }),
    ],
    poll: Some(poll),
    on_key: Some(handle_key),
    fonts: FONTS.get_or_init(|| {
        let at = std::time::Instant::now();
        let fonts = load_fonts();
        timing("fonts", at);
        fonts
    }),
    families: ("Segoe UI, Inter", "Consolas, IBM Plex Mono"),
    ..AppSpec::new("Lyre", (1076.0, 600.0), init, view)
}
}

fn main() {
    let start = *PROCESS_START.get_or_init(std::time::Instant::now);
    record_panics();
    // The uninstaller's way to give folders and the Open and Save dialogs back
    // to whatever had them before.
    if std::env::args().any(|arg| arg == "--restore-default") {
        if let Err(err) = defaultmanager::restore() {
            eprintln!("lyre: {err}");
        }
        return;
    }
    // The Win+E helper: no window, only the keyboard hook.
    if winkey::run_helper_if_asked() {
        return;
    }
    // Another app's Open or Save dialog: this window answers it and ends.
    let picking = match picker::launch() {
        picker::Launch::Normal => false,
        picker::Launch::Picking => true,
        picker::Launch::Failed(err) => {
            eprintln!("lyre: {err}");
            std::process::exit(1);
        }
    };
    // A launch the shell meant for Explorer itself (a /select reveal, a shell
    // namespace) is handed back rather than opened as a folder.
    if !picking && defaultmanager::forward_unhostable_launch() {
        return;
    }
    // One process for every folder opened while Lyre runs: a later launch hands
    // its folder to the running window as a tab and ends here. An Open or Save
    // dialog answers its own app, so it never joins or takes the instance.
    if !picking && !is_headless() && !instance::claim() {
        return;
    }
    // Win+E is launched by full path, so no shell verb catches it: a helper
    // takes the key while Lyre is the folder handler.
    if !picking && !is_headless() {
        winkey::install();
    }
    // Before any window opens, so the first frame already shows the favorites
    // and pins the 0.2 application left behind.
    import_legacy_library();
    timing("legacy import", start);
    // The launch used to build a whole second App here just to say what it had
    // scanned: one folder read and every preference, twice, before the window
    // existed. The entry count is a development aid, so it is only asked for
    // when someone asks for it.
    if std::env::var_os("LYRE_REPORT_SCAN").is_some() {
        let at = std::time::Instant::now();
        let probe = init();
        timing("probe init", at);
        eprintln!(
            "lyre-rune: {} entries in {} in {:.2} ms",
            probe.entries.len(),
            probe.root.display(),
            probe.scan_ms
        );
    }
    // No system frame. The tab strip is the titlebar now, so the drawn
    // minimize/maximize/close controls and window_drag own that job; leaving
    // decorations on would stack a second, native bar above it.
    run_windows(move |displays| {
        // Open at the size the window was last left at, clamped to the screen it
        // will actually open on so a size remembered from a larger display still
        // fits, and never below the window's own minimum.
        let saved = rune::prefs::Prefs::open(PREFS_ID).get::<(u32, u32)>("window_size");
        let primary = displays.iter().find(|d| d.primary).or(displays.first());
        let physical = saved.and_then(|(width, height)| {
            let display = primary?;
            fit_to_screen((width, height), display.size, display.scale as f32)
        });
        let position = primary.map(|display| {
            let size = physical.unwrap_or_else(|| {
                let scale = display.scale.max(0.5) as f32;
                (
                    ((1076.0 * scale).round() as u32).min(display.size.0),
                    ((600.0 * scale).round() as u32).min(display.size.1),
                )
            });
            center_on_screen(size, display.position, display.size)
        });
        [lyre_window(multiwin::FIRST.to_string(), None, position, physical, picking).boxed()]
    });
    // Closed without an answer (the title bar's close, Alt+F4): the app is told
    // the pick was cancelled rather than left to show its fallback.
    picker::cancel_if_unanswered();
}

#[cfg(all(test, target_os = "windows"))]
mod customize_tests {
    use super::*;

    /// A Custom choice survives a restart, including its base, accent, sliders,
    /// backdrop, corners, and effect switches, and resolves `dark` from the stored base.
    #[test]
    fn a_custom_appearance_survives_a_restart() {
        let store = "lyre-rune-custom-test";
        let mut before = init();
        before.theme = theme::Theme::Custom;
        before.custom = theme::CustomTheme {
            accent: c("#7b68ee"),
            dark: false,
            surface_tint: 0.12,
            panel_opacity: 0.72,
            blur_radius: 18.0,
            backdrop: theme::BackdropStyle::Acrylic,
            corners: theme::CornerStyle::Rounded,
            fx_enabled: true,
            fx_frosted: false,
            fx_shadows: false,
            fx_borders: false,
        };
        before.dark = true;
        persist_to(&before, store);

        let mut after = init();
        after.theme = theme::Theme::System;
        after.custom = theme::CustomTheme::default();
        load_prefs_from(&mut after, store);
        assert_eq!(after.theme, theme::Theme::Custom);
        assert!(!after.dark, "a light base resolves to light, not the desktop");
        assert_eq!(after.custom.accent_hex(), "#7b68ee");
        assert!((after.custom.surface_tint - 0.12).abs() < 1e-6);
        assert!((after.custom.panel_opacity - 0.72).abs() < 1e-6);
        assert!((after.custom.blur_radius - 18.0).abs() < 1e-6);
        assert_eq!(after.custom.backdrop, theme::BackdropStyle::Acrylic);
        assert_eq!(after.custom.corners, theme::CornerStyle::Rounded);
        assert!(after.custom.fx_enabled);
        assert!(!after.custom.fx_frosted && !after.custom.fx_shadows && !after.custom.fx_borders);

        let mut prefs = rune::prefs::Prefs::open(store);
        for key in [
            "theme",
            "custom_accent",
            "custom_dark",
            "surface_tint",
            "panel_opacity",
            "blur_radius",
            "backdrop",
            "corners",
            "fx_enabled",
            "fx_frosted",
            "fx_shadows",
            "fx_borders",
        ] {
            let _ = prefs.remove(key);
        }
    }

    /// Changing any custom color or effect must mark the state as changed so
    /// poll writes it; a saved accent must also reach the palette.
    #[test]
    fn custom_colors_change_the_palette_and_the_saved_state() {
        let mut s = init();
        let base = prefs_signature(&s);
        s.theme = theme::Theme::Custom;
        s.dark = true;
        s.custom.accent = c("#ff8c00");
        assert_ne!(prefs_signature(&s), base, "the accent is part of the saved state");
        let accent = paint(&s, 1.0).accent;
        assert_eq!(accent, rune::color::hex("#ff8c00").unwrap());

        s.custom.fx_frosted = !s.custom.fx_frosted;
        assert_ne!(prefs_signature(&s), base, "effects are part of the saved state");
    }

    /// Letting Lyre read Windows' menu is a preference, not a session setting:
    /// a switch forgotten on restart would be pointless. This round-trips the
    /// real save and restore through a store of its own, so it neither depends
    /// on nor disturbs the person's settings.
    #[test]
    fn reading_windows_menu_survives_a_restart() {
        let store = "lyre-rune-prefs-test";
        let mut before = init();
        before.shell_menu = true;
        before.menu_shown = vec!["shell|t:scan with bitdefender".into()];
        persist_to(&before, store);

        let mut after = init();
        after.shell_menu = false;
        after.menu_shown.clear();
        load_prefs_from(&mut after, store);
        assert!(after.shell_menu);
        assert_eq!(after.menu_shown, vec!["shell|t:scan with bitdefender".to_string()]);

        let mut prefs = rune::prefs::Prefs::open(store);
        let _ = prefs.remove("shell_menu");
        let _ = prefs.remove("menu_shown");
    }

    /// Two windows share one store: one changing its menu and the other
    /// changing something else must not put the old menu back.
    #[test]
    fn a_second_window_saving_keeps_the_first_windows_menu() {
        let store = format!("lyre-rune-two-windows-test-{}", std::process::id());
        let mut first = init();
        let mut second = init();
        first.menu_shown = vec!["shell|v:cmd".into()];
        second.menu_shown = vec!["shell|v:cmd".into()];
        persist_to(&first, &store);
        load_prefs_from(&mut first, &store);
        load_prefs_from(&mut second, &store);

        first.menu_shown.push("shell|t:scan with bitdefender".into());
        persist_to(&first, &store);
        second.recent.insert(0, "elsewhere.txt".into());
        persist_to(&second, &store);

        let mut back = init();
        load_prefs_from(&mut back, &store);
        assert_eq!(back.menu_shown, first.menu_shown, "the first window's menu stays");
        assert_eq!(back.recent.first().map(String::as_str), Some("elsewhere.txt"), "the second window's change lands");
        if let Some(p) = rune::prefs::Prefs::open(&store).path() {
            let _ = std::fs::remove_dir_all(p.parent().unwrap_or(p));
        }
    }

    /// Someone who had allowed an extension under the old per-extension switch
    /// keeps third-party items without being asked again.
    #[test]
    fn an_allowed_extension_turns_on_reading_windows_menu() {
        let store = "lyre-rune-prefs-migrate-test";
        let mut prefs = rune::prefs::Prefs::open(store);
        let _ = prefs.remove("shell_menu");
        let _ = prefs.set("handler_loaded", &vec!["{23170F69-40C1-278A-1000-000100020000}".to_string()]);
        drop(prefs);
        let mut s = init();
        s.shell_menu = false;
        load_prefs_from(&mut s, store);
        assert!(s.shell_menu);
        let mut prefs = rune::prefs::Prefs::open(store);
        let _ = prefs.remove("handler_loaded");
    }

    /// Windows' real menu, read for a selection of three files: it has to come
    /// back, carry Windows' own commands by their verbs, and list them in the
    /// customize dialog.
    #[test]
    fn windows_menu_is_read_for_the_whole_selection() {
        let dir = std::env::temp_dir().join(format!("lyre-shellmenu-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let paths: Vec<String> = (0..3)
            .map(|n| {
                let file = dir.join(format!("part{n}.txt"));
                std::fs::write(&file, b"x").unwrap();
                file.to_string_lossy().into_owned()
            })
            .collect();
        let target = shellmenu::Target {
            paths: paths.clone(),
            background: false,
        };
        let (tx, rx) = std::sync::mpsc::channel();
        shellmenu::build(target.clone(), None, move |answer| {
            let _ = tx.send(answer);
        });
        let built = rx
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("the shell thread answers")
            .expect("Windows has a menu for three text files");
        let ids: Vec<&str> = built
            .items
            .iter()
            .flat_map(|item| item.flatten())
            .map(|item| item.id.as_str())
            .collect();
        for verb in ["shell|v:copy", "shell|v:delete", "shell|v:properties"] {
            assert!(ids.contains(&verb), "{verb} missing from {ids:?}");
        }

        let mut s = init();
        s.shell_menu = true;
        s.customize_open = true;
        s.customize_item = Some(paths[0].clone());
        s.customize_tab = MenuScope::Items;
        s.shell_built = Some(shellmenu::Built {
            target: shellmenu::Target {
                paths: vec![paths[0].clone()],
                background: false,
            },
            ..built
        });
        let groups = customize_groups(&s);
        let windows = groups
            .iter()
            .find(|group| group.owner == shellmenu::WINDOWS_GROUP)
            .expect("Windows' own commands are a group");
        assert!(windows.lines.iter().any(|line| line.id == "shell|v:copy"));
        assert_eq!(groups.last().map(|group| group.owner.as_str()), Some(shellmenu::WINDOWS_GROUP));

        std::fs::remove_dir_all(&dir).ok();
    }
}

#[cfg(test)]
mod menu_custom_tests {
    use super::*;

    fn leaf(id: &str, label: &str, group: &str) -> shellmenu::Item {
        shellmenu::Item {
            id: id.into(),
            label: label.into(),
            group: group.into(),
            enabled: true,
            command: shellmenu::Command::Menu(1),
            children: Vec::new(),
        }
    }

    fn fake_menu(s: &mut App) {
        let target = customize_target(s);
        s.shell_built = Some(shellmenu::Built {
            target,
            session: 1,
            items: vec![
                leaf("shell|v:copy", "Copy", shellmenu::WINDOWS_GROUP),
                leaf("shell|t:scan with bitdefender", "Scan with Bitdefender", shellmenu::OTHER_GROUP),
                shellmenu::Item {
                    id: "shell|t:7-zip".into(),
                    label: "7-Zip".into(),
                    group: "7-Zip".into(),
                    enabled: true,
                    command: shellmenu::Command::None,
                    children: vec![
                        leaf("shell|t:7-zip > open archive", "Open archive", "7-Zip"),
                        shellmenu::Item {
                            id: "shell|t:7-zip > crc sha".into(),
                            label: "CRC SHA".into(),
                            group: "7-Zip".into(),
                            enabled: true,
                            command: shellmenu::Command::None,
                            children: vec![leaf("shell|t:7-zip > crc sha > crc-32", "CRC-32", "7-Zip")],
                        },
                    ],
                },
            ],
        });
    }

    /// The dialog used to miss items the menu has: every one of Lyre's own
    /// items is listed on one tab or the other, and every switch the menu reads
    /// is one the dialog offers.
    #[test]
    fn every_lyre_item_can_be_switched() {
        let mut s = init();
        let mut listed: Vec<String> = Vec::new();
        for tab in [MenuScope::Items, MenuScope::Background] {
            s.customize_tab = tab;
            let groups = customize_groups(&s);
            assert_eq!(groups[0].owner, LYRE_GROUP);
            listed.extend(groups[0].lines.iter().map(|line| line.id.clone()));
        }
        let all: Vec<String> = CUSTOM_ITEMS.iter().map(|(id, _, _)| id.to_string()).collect();
        assert_eq!(listed, all);
        for id in ["open-location", "sort", "view"] {
            assert!(all.iter().any(|known| known == id), "{id} has no switch");
        }

        let source = include_str!("main.rs");
        // Spelled in pieces so this line is not itself a match.
        let needle = format!("{}{}(s, \"", "menu_", "visible");
        for part in source.split(needle.as_str()).skip(1) {
            let id = part.split('"').next().unwrap_or("");
            assert!(all.iter().any(|known| known == id), "the menu reads {id}, which the dialog cannot switch");
        }
    }

    /// Groups open and close on a click. They used to open on hover, which made
    /// the list grow and shrink under the pointer and broke scrolling.
    #[test]
    fn a_group_opens_and_closes_on_click() {
        let mut s = init();
        open_customize(&mut s, None, MenuScope::Items);
        assert_eq!(s.customize_expanded, vec![LYRE_GROUP.to_string()]);
        toggle_customize_group(&mut s, "7-Zip");
        assert!(s.customize_expanded.iter().any(|name| name == "7-Zip"));
        toggle_customize_group(&mut s, "7-Zip");
        assert!(!s.customize_expanded.iter().any(|name| name == "7-Zip"));
    }

    /// Windows' items are listed by owner, a submenu under its own name with
    /// deeper levels spelled out, and Windows' own commands last.
    #[test]
    fn windows_items_are_grouped_by_owner() {
        let mut s = init();
        // The saved settings may already hold choices of the person's own.
        s.menu_shown.clear();
        s.shell_menu = true;
        open_customize(&mut s, Some(std::env::temp_dir().to_string_lossy().into_owned()), MenuScope::Items);
        fake_menu(&mut s);
        let groups = customize_groups(&s);
        let owners: Vec<&str> = groups.iter().map(|group| group.owner.as_str()).collect();
        assert_eq!(owners, vec![LYRE_GROUP, shellmenu::OTHER_GROUP, "7-Zip", shellmenu::WINDOWS_GROUP]);
        let zip = &groups[2];
        let labels: Vec<&str> = zip.lines.iter().map(|line| line.label.as_str()).collect();
        assert_eq!(labels, vec!["Open archive", "CRC SHA › CRC-32"]);
        assert!(groups.iter().skip(1).all(|group| group.lines.iter().all(|line| !line.shown)));

        // Nothing of Windows' is listed until the person allows reading it.
        s.shell_menu = false;
        assert_eq!(customize_groups(&s).len(), 1);
    }

    /// Third-party items are off until turned on, and a right-click asks
    /// Windows for nothing until one is.
    #[test]
    fn windows_items_are_opt_in() {
        let mut s = init();
        // The saved settings may already hold choices of the person's own.
        s.menu_shown.clear();
        s.shell_menu = true;
        s.view = View::Files;
        s.menu = Some(Menu::Context { scope: CtxScope::Background, target: 0, x: 0.0, y: 0.0 });
        sync_shell_menu(&mut s);
        assert!(s.shell_pending.is_none(), "nothing is on, so nothing is read");

        s.menu_shown.push("shell|t:scan with bitdefender".into());
        sync_shell_menu(&mut s);
        let (target, wanted) = s.shell_pending.clone().expect("an item is on, so the menu is read");
        assert!(target.background);
        assert_eq!(wanted, Some(vec!["shell|t:scan with bitdefender".to_string()]), "only what is on is read");
        assert!(shell_held(&s), "the menu waits for the items instead of growing later");

        // The answer is matched to what was asked; on systems without a shell
        // menu it is an error the dialog shows.
        let deadline = Instant::now() + std::time::Duration::from_secs(30);
        while s.shell_pending.is_some() && Instant::now() < deadline {
            drain_shell_menu(&mut s);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(s.shell_pending.is_none());
        #[cfg(not(target_os = "windows"))]
        assert!(s.shell_error.is_some());
    }

    /// A menu held for Windows' items used to pop in whole when the wait
    /// ended, because nothing the person did caused that frame. The frame that
    /// shows it is now known, so the opening animation can play on it.
    #[test]
    fn a_held_menu_still_animates_open() {
        let mut s = init();
        s.menu = Some(Menu::Context { scope: CtxScope::Background, target: 0, x: 0.0, y: 0.0 });
        s.shell_pending = Some((customize_target(&s), Some(Vec::new())));
        s.shell_hold = Some(Instant::now() + std::time::Duration::from_secs(60));
        let was_held = shell_held(&s);
        assert!(was_held);
        assert!(!menu_released(&s, was_held), "still waiting, so nothing shows yet");
        s.shell_hold = None;
        assert!(menu_released(&s, was_held), "the wait ended, so the menu shows now");
        assert!(!menu_released(&s, false), "a menu that was never held opens on the click");
        s.menu = None;
        assert!(!menu_released(&s, was_held), "a menu closed during the wait has nothing to show");
    }

    /// The menu grows out of the corner nearest the click, also when it had to
    /// move up or left to stay inside the window.
    #[test]
    fn a_menu_opens_from_the_click() {
        assert_eq!(menu_origin(420.0, 200.0, 420.0, 200.0), (0.0, 0.0));
        assert_eq!(menu_origin(300.0, 200.0, 580.0, 200.0), (1.0, 0.0));
        assert_eq!(menu_origin(420.0, 120.0, 420.0, 560.0), (0.0, 1.0));
        assert_eq!(menu_origin(300.0, 120.0, 580.0, 560.0), (1.0, 1.0));
    }

    /// Only the items turned on reach the menu, and a submenu shows as a heading
    /// only when something under it is on.
    #[test]
    fn only_turned_on_items_reach_the_menu() {
        let mut s = init();
        // The saved settings may already hold choices of the person's own.
        s.menu_shown.clear();
        s.shell_menu = true;
        open_customize(&mut s, None, MenuScope::Items);
        fake_menu(&mut s);
        let items = s.shell_built.as_ref().unwrap().items.clone();
        let p = paint(&s, 1.0);
        let mut rows = Vec::new();
        let mut h = 0.0;
        push_shell_rows(&s, p, &items, None, &mut rows, &mut h);
        assert!(rows.is_empty());

        s.menu_shown.push("shell|t:scan with bitdefender".into());
        s.menu_shown.push("shell|t:7-zip > crc sha > crc-32".into());
        push_shell_rows(&s, p, &items, None, &mut rows, &mut h);
        // Scan, the 7-Zip heading, the CRC SHA heading, CRC-32.
        assert_eq!(rows.len(), 4);
    }

    /// Choices made under the old registry list carry over where Windows' menu
    /// names the same item.
    #[test]
    fn old_choices_carry_over() {
        let migrated = migrate_menu_shown(vec![
            "verb|file|Open_in_Terminal".into(),
            "verb|folder|open_in_terminal".into(),
            "verb|file|parent/child".into(),
            "handler|{23170F69-40C1-278A-1000-000100020000}|Add to archive...".into(),
            "shell|t:scan with bitdefender".into(),
        ]);
        assert_eq!(
            migrated,
            vec!["shell|v:open_in_terminal".to_string(), "shell|t:scan with bitdefender".to_string()]
        );
    }
}

#[cfg(test)]
mod start_tests {
    use super::*;

    /// An installed copy is launched from its own folder, so falling back to the
    /// working directory opened Lyre in `%LOCALAPPDATA%\Programs\Lyre` instead of
    /// the quick start screen.
    #[test]
    fn a_plain_launch_starts_on_quick_access() {
        if std::env::var_os("LYRE_RUNE_PATH").is_some() {
            // A path in the environment is a request to open it; nothing to check.
            return;
        }
        let s = init();
        if s.view == View::Files {
            // Only reachable if the shell handed a folder over, which the test
            // harness never does; leave it rather than fail on a stray argument.
            return;
        }
        assert!(
            matches!(s.view, View::QuickAccess),
            "a plain launch opens on Quick Access"
        );
        assert_eq!(s.tab, "Quick Access");
    }
}

#[cfg(test)]
mod view_pref_tests {
    use super::*;

    /// The reported bug: This PC turned a Date modified, descending sort into
    /// Name, descending, because laying its page out put the column back to the
    /// first one and left the direction behind. No page owns the view, the sort
    /// or the details pane.
    #[test]
    fn no_page_overwrites_the_view_sort_or_details_pane() {
        let mut s = init();
        s.mode = Mode::List;
        s.sort = 1; // Date modified
        s.sort_desc = true;
        s.preview = true;
        for page in 0..4 {
            match page {
                // Startup, This PC, the Gallery where this machine has one, and
                // a new tab.
                1 => navigate(&mut s, 9),
                2 => {
                    if gallery_folder().is_none() {
                        continue;
                    }
                    navigate(&mut s, 1);
                }
                3 => new_tab(&mut s),
                _ => load(&mut s, Fixture::QuickAccess),
            }
            assert!(matches!(s.mode, Mode::List), "page {page} changed the view");
            assert_eq!(s.sort, 1, "page {page} changed the sort column");
            assert!(s.sort_desc, "page {page} changed the sort direction");
            assert!(s.preview, "page {page} changed the details pane");
        }
    }

    /// The reported bug: opening This PC turned the details pane on, and the
    /// choice was then saved, so it stayed on everywhere afterwards. The Gallery
    /// did the same, so every page answers to the same rule.
    #[test]
    fn opening_a_page_keeps_the_details_pane_as_it_was() {
        for preview in [false, true] {
            for open in 0..2 {
                let mut s = init();
                s.preview = preview;
                // Both the rail row and a step back onto the page.
                if open == 0 {
                    navigate(&mut s, 9);
                } else {
                    load(&mut s, Fixture::ThisPc);
                }
                assert_eq!(
                    s.preview, preview,
                    "This PC must not change the person's details pane"
                );
            }
            // Quick Access goes through the same loader.
            let mut s = init();
            s.preview = preview;
            load(&mut s, Fixture::QuickAccess);
            assert_eq!(s.preview, preview, "Quick Access must leave the pane alone");
            // The Gallery, on a machine that has Pictures to draw it from.
            if gallery_folder().is_some() {
                let mut s = init();
                s.preview = preview;
                navigate(&mut s, 1);
                assert!(s.view == View::Gallery, "the rail press opened the Gallery");
                assert_eq!(s.preview, preview, "the Gallery must leave the pane alone");
            }
        }
    }

    #[test]
    fn center_on_screen_keeps_large_window_inside_display() {
        assert_eq!(center_on_screen((1920, 1080), (0, 0), (1920, 1080)), (0, 0));
        assert_eq!(center_on_screen((1600, 900), (100, 50), (1920, 1080)), (260, 140));
        assert_eq!(center_on_screen((2560, 1440), (0, 0), (1920, 1080)), (0, 0));
    }

    #[test]
    fn arrow_down_and_up_step_by_grid_columns() {
        let mut s = init();
        s.view = View::Files;
        s.mode = Mode::Grid;
        s.viewport_rect.set([0.0, 0.0, 400.0, 400.0]);
        s.entries = (0..8)
            .map(|i| Entry {
                name: format!("item-{i}"),
                path: format!("/tmp/item-{i}"),
                is_dir: false,
                hidden: false,
                system: false,
                kind: Kind::Text,
                size: 1,
                modified: String::new(),
                modified_at: Some(0),
                type_label: "File".into(),
                fixture: false,
                fixture_size: String::new(),
            })
            .collect();
        s.visible = (0..8).collect();
        s.focused = Some(0);
        let cols = grid_columns(&s);
        assert_eq!(cols, 3);
        let mut rt = rune::Runtime::new(s, view, (1000.0, 800.0), rune::Env::new(true, 1.0));
        let down = rune::KeyEvent { key: rune::Key::Down, mods: rune::Mods::default() };
        let up = rune::KeyEvent { key: rune::Key::Up, mods: rune::Mods::default() };
        rt.update(|s, tx| {
            assert!(handle_key(s, &down, tx));
            assert_eq!(s.focused, Some(3));
            assert!(handle_key(s, &up, tx));
            assert_eq!(s.focused, Some(0));
        });
    }

    #[test]
    fn old_open_with_defaults_are_dropped_on_save() {
        let id = format!("lyre-openwith-test-{}", std::process::id());
        let mut old = rune::prefs::Prefs::open(&id);
        let mut defaults = std::collections::BTreeMap::new();
        defaults.insert(".md".to_string(), r"Applications\Notepad.exe".to_string());
        old.set("openwith_defaults", &defaults).unwrap();
        let mut s = init();
        load_prefs_from(&mut s, &id);
        persist_to(&s, &id);
        let saved = rune::prefs::Prefs::open(&id);
        let left = saved.contains("openwith_defaults");
        if let Some(p) = saved.path() {
            let _ = std::fs::remove_dir_all(p.parent().unwrap_or(p));
        }
        assert!(!left, "the system's own default wins, so Lyre keeps none of its own");
    }
}

#[cfg(test)]
mod window_tests {
    use super::*;

    #[test]
    fn a_remembered_size_is_kept_when_it_fits() {
        assert_eq!(fit_to_screen((1200, 800), (1920, 1080), 1.0), Some((1200, 800)));
    }

    #[test]
    fn a_size_bigger_than_the_screen_is_pulled_back_inside_it() {
        // Remembered from a larger display.
        assert_eq!(fit_to_screen((2560, 1440), (1920, 1080), 1.0), Some((1920, 1080)));
    }

    #[test]
    fn a_size_below_the_minimum_is_raised_to_it() {
        // The window's own floor at this scale.
        assert_eq!(
            fit_to_screen((300, 200), (1920, 1080), 1.0),
            Some((MIN_W as u32, MIN_H as u32))
        );
        // At 2x the floor is twice as many physical pixels.
        assert_eq!(
            fit_to_screen((300, 200), (3840, 2160), 2.0),
            Some(((MIN_W * 2.0) as u32, (MIN_H * 2.0) as u32))
        );
    }

    #[test]
    fn a_screen_smaller_than_the_minimum_does_not_panic_or_overflow_it() {
        // The minimum has to give way to the screen rather than clamp() panic.
        assert_eq!(fit_to_screen((1200, 800), (640, 400), 1.0), Some((640, 400)));
    }

    #[test]
    fn a_screen_with_no_size_keeps_the_default() {
        assert_eq!(fit_to_screen((1200, 800), (0, 0), 1.0), None);
    }
}

#[cfg(test)]
mod rail_tests {
    use super::*;

    /// The chevrons on This PC and Cloud were decoration: there was no state
    /// behind them, so pressing one navigated instead of opening anything.
    #[test]
    fn a_chevron_opens_and_closes_its_list() {
        let mut s = init();
        assert!(s.rail_open.is_empty());

        toggle_rail(&mut s, 9);
        assert_eq!(s.rail_open, vec![9]);
        toggle_rail(&mut s, 9);
        assert!(s.rail_open.is_empty(), "pressing again closes it");

        // Two places open independently, and closing one leaves the other.
        toggle_rail(&mut s, 9);
        toggle_rail(&mut s, 10);
        assert_eq!(s.rail_open, vec![9, 10]);
        toggle_rail(&mut s, 9);
        assert_eq!(s.rail_open, vec![10]);
    }
    /// The rail used to fall back to the bare letter, so an unnamed system drive
    /// read "C:". The volume names itself by kind instead.
    #[test]
    fn an_unnamed_drive_is_named_by_what_it_is() {
        let drive = |kind, name: &str| volumes::Volume {
            path: PathBuf::from(name),
            label: String::new(),
            kind,
            free: 0,
            total: 0,
        };
        assert_eq!(drive(volumes::VolumeKind::Fixed, r"C:\").title(), "Local Disk (C:)");
        assert_eq!(
            drive(volumes::VolumeKind::Removable, r"E:\").title(),
            "Removable Disk (E:)"
        );
    }
}

#[cfg(test)]
mod sort_tests {
    use super::*;

    /// A folder or file with a chosen size, timestamp and type name.
    fn item(name: &str, is_dir: bool, size: u64, day: u64, type_label: &str) -> Entry {
        let secs = (day * 86_400) as i64;
        Entry {
            name: name.to_string(),
            path: format!("C:/probe/{name}"),
            is_dir,
            size: if is_dir { 0 } else { size },
            modified: format_time(secs),
            modified_at: Some(secs),
            type_label: type_label.to_string(),
            kind: if is_dir { Kind::Folder } else { Kind::Text },
            hidden: false,
            system: false,
            fixture: false,
            fixture_size: String::new(),
        }
    }

    fn order_with(sort: u8, desc: bool, entries: Vec<Entry>) -> Vec<String> {
        let mut s = init();
        s.view = View::Files;
        s.keep_order = false;
        s.count_override = None;
        s.searching = false;
        s.search_edit.text.clear();
        s.filter = Filter::All;
        s.group_by_date = false;
        s.sort = sort;
        s.sort_desc = desc;
        s.entries = entries;
        refresh_visible(&mut s);
        s.visible
            .iter()
            .map(|&index| s.entries[index].name.clone())
            .collect()
    }

    /// Day 40 is February, day 300 is November, so as text "11/…" sorts before
    /// "2/…" and the old string comparison put the older file last.
    fn probe() -> Vec<Entry> {
        vec![
            item("zeta", true, 0, 50, "File folder"),
            item("b-late", false, 10, 300, "Text document"),
            item("a-early", false, 500, 40, "Text document"),
            item("c-early", false, 50, 40, "Image"),
        ]
    }

    #[test]
    fn date_modified_orders_by_the_timestamp_not_its_text() {
        assert_eq!(
            order_with(1, false, probe()),
            ["zeta", "a-early", "c-early", "b-late"]
        );
        assert_eq!(
            order_with(1, true, probe()),
            ["zeta", "b-late", "a-early", "c-early"]
        );
    }

    #[test]
    fn name_size_and_type_order_as_expected() {
        assert_eq!(
            order_with(0, false, probe()),
            ["zeta", "a-early", "b-late", "c-early"]
        );
        assert_eq!(
            order_with(0, true, probe()),
            ["zeta", "c-early", "b-late", "a-early"]
        );
        assert_eq!(
            order_with(3, false, probe()),
            ["zeta", "b-late", "c-early", "a-early"]
        );
        assert_eq!(
            order_with(3, true, probe()),
            ["zeta", "a-early", "c-early", "b-late"]
        );
        // Image beats Text document, whatever the direction.
        let by_type = order_with(2, false, probe());
        assert_eq!(by_type[1], "c-early");
    }

    #[test]
    fn folders_lead_in_every_direction() {
        for sort in 0..4u8 {
            for desc in [false, true] {
                let order = order_with(sort, desc, probe());
                assert_eq!(order.first().map(String::as_str), Some("zeta"));
            }
        }
    }
}

#[cfg(test)]
mod scan_tests {
    use super::*;

    #[test]
    fn a_cancelled_scan_reads_nothing() {
        let dir = std::env::temp_dir().join(format!("lyre-scan-cancel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for n in 0..64 {
            std::fs::write(dir.join(format!("f{n}.txt")), b"x").unwrap();
        }
        let cancelled = std::sync::atomic::AtomicBool::new(true);
        let (entries, _) = scan_until(&dir, &cancelled, |_| {});
        assert!(entries.is_empty(), "nothing is read once cancelled");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_long_scan_reports_how_far_it_has_read() {
        let dir = std::env::temp_dir().join(format!("lyre-scan-progress-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for n in 0..300 {
            std::fs::write(dir.join(format!("f{n}.txt")), b"x").unwrap();
        }
        let never = std::sync::atomic::AtomicBool::new(false);
        let mut seen = Vec::new();
        let (entries, _) = scan_until(&dir, &never, |count| seen.push(count));
        assert_eq!(entries.len(), 300);
        assert_eq!(seen, vec![256], "progress is reported as the read advances");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn navigating_fills_the_list_from_the_worker() {
        let dir = std::env::temp_dir().join(format!("lyre-scan-nav-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for n in 0..3 {
            std::fs::write(dir.join(format!("f{n}.txt")), b"x").unwrap();
        }

        let mut s = init();
        go(&mut s, dir.clone());
        assert!(s.scan_rx.is_some(), "the read is handed to a worker");
        assert!(s.entries.is_empty(), "and the list does not wait for it");

        // Drain the way `poll` does until the worker answers.
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        while s.scan_rx.is_some() && Instant::now() < deadline {
            drain_scan(&mut s);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(s.scan_rx.is_none(), "the worker finished in time");
        assert_eq!(s.entries.len(), 3, "its answer became the list");
        assert_eq!(s.root, dir);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn an_answer_for_a_folder_already_left_is_dropped() {
        let mut s = init();
        let shown = s.root.clone();
        s.scan_want = Some(PathBuf::from("elsewhere"));
        let (tx, rx) = std::sync::mpsc::channel();
        s.scan_rx = Some(rx);

        tx.send(ScanMsg::Done(Box::new(ScanDone {
            path: shown.clone(),
            entries: Vec::new(),
            scan_ms: 1.0,
            cancelled: false,
        })))
        .unwrap();

        drain_scan(&mut s);
        assert_eq!(s.root, shown, "the folder on screen does not change");
        assert!(
            s.scan_rx.is_some(),
            "the scan actually wanted keeps its channel"
        );
        assert_eq!(
            s.scan_want.as_deref(),
            Some(Path::new("elsewhere")),
            "and is still the one waited for"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression: the first render of a folder must not extract shell icons on
    /// the calling (UI) thread. A miss queues work and draws the glyph; the
    /// answer lands in the cache only when drained, as `poll` does.
    #[test]
    fn icon_miss_queues_worker_and_lands_through_drain() {
        let s = init();
        let path = std::env::current_exe().unwrap().to_string_lossy().into_owned();
        let e = Entry {
            name: "app.exe".into(),
            path,
            is_dir: false,
            size: 0,
            modified: String::new(),
            modified_at: None,
            type_label: "Application".into(),
            kind: classify("app.exe", false),
            hidden: false,
            system: false,
            fixture: false,
            fixture_size: String::new(),
        };
        let key = icon_key(&e);
        let _ = entry_icon(&s, &e, paint(&s, 1.0), 16.0);
        assert_eq!(s.icons_pending.get(), 1, "the miss must queue exactly one job");
        assert_eq!(
            s.icon_cache.borrow().get(&key).unwrap().size(),
            (0, 0),
            "nothing may be extracted synchronously on the calling thread"
        );
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        while s.icons_pending.get() > 0 && Instant::now() < deadline {
            drain_icons(&s);
            if s.icons_pending.get() > 0 {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        assert_eq!(s.icons_pending.get(), 0, "the worker answer must drain");
        #[cfg(target_os = "windows")]
        {
            // The shell is allowed to answer "no icon" while the machine is
            // loaded: this suite runs a whole App per test, so on a wide machine
            // the first few asks land while dozens of workers are running and
            // come back empty, and the same ask succeeds a moment later. A miss
            // is queued again rather than read as the worker being broken, which
            // is what a wrong answer looks like here: it stays empty every time.
            let mut landed = s.icon_cache.borrow().get(&key).unwrap().size();
            for _ in 0..8 {
                if landed != (0, 0) {
                    break;
                }
                s.icon_cache.borrow_mut().remove(&key);
                let _ = entry_icon(&s, &e, paint(&s, 1.0), 16.0);
                while s.icons_pending.get() > 0 {
                    drain_icons(&s);
                    if s.icons_pending.get() > 0 {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                }
                landed = s.icon_cache.borrow().get(&key).unwrap().size();
                if landed == (0, 0) {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }
            }
            assert_ne!(
                landed,
                (0, 0),
                "an executable's shell icon must arrive through the worker"
            );
        }
        // A second render is a pure cache hit: no new job.
        let _ = entry_icon(&s, &e, paint(&s, 1.0), 16.0);
        assert_eq!(s.icons_pending.get(), 0);
    }

    /// A live refresh must not disturb the person: selection, focus and anchor
    /// follow their paths through a reordered listing, and the scroll stays.
    #[test]
    fn refresh_keeps_selection_focus_and_scroll_on_their_paths() {
        let mut s = init();
        s.view = View::Files;
        let entry = |name: &str| Entry {
            name: name.into(),
            path: format!("/fake/{name}"),
            is_dir: false,
            size: 1,
            modified: String::new(),
            modified_at: None,
            type_label: "File".into(),
            kind: classify(name, false),
            hidden: false,
            system: false,
            fixture: false,
            fixture_size: String::new(),
        };
        s.entries = vec![entry("a"), entry("b"), entry("c")];
        refresh_visible(&mut s);
        s.selected = vec![1];
        s.focused = Some(1);
        s.anchor = Some(1);
        s.scroll_off.set(120.0);
        update_selection_detail(&mut s);
        let root = s.root.clone();
        apply_refresh(&mut s, watch::Refreshed {
            path: root.clone(),
            entries: vec![entry("new"), entry("c"), entry("b"), entry("a")],
            scan_ms: 0.1,
        });
        let names = |idx: &Vec<usize>| idx.iter().map(|&i| s.entries[i].name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&s.selected), vec!["b"]);
        assert_eq!(s.focused.map(|i| s.entries[i].name.as_str()), Some("b"));
        assert_eq!(s.anchor.map(|i| s.entries[i].name.as_str()), Some("b"));
        assert_eq!(s.scroll_off.get(), 120.0);
        // A selected file that disappears leaves no dangling index behind.
        apply_refresh(&mut s, watch::Refreshed {
            path: root,
            entries: vec![entry("new"), entry("c"), entry("a")],
            scan_ms: 0.1,
        });
        assert!(s.selected.is_empty());
        assert_eq!(s.focused, None);
    }

    /// The whole live-refresh path: arming on the open folder, an external
    /// write, and the rescan landing in the showing entries without a poll
    /// timer — the watcher thread does the waiting and the scanning.
    #[test]
    fn an_external_write_lands_in_the_open_folder() {
        let dir = std::env::temp_dir().join(format!("lyre-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = init();
        s.waker = Some(std::sync::Arc::new(|| {}));
        s.view = View::Files;
        s.root = dir.clone();
        s.entries = scan(&dir).0;
        refresh_visible(&mut s);
        sync_watch(&mut s);
        assert!(s.watch.is_some(), "the open folder must be watched");
        std::fs::write(dir.join("appeared.txt"), b"x").unwrap();
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        let mut landed = false;
        while Instant::now() < deadline {
            if drain_watch(&mut s) {
                landed = s.entries.iter().any(|e| e.name == "appeared.txt");
                if landed {
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(landed, "the external write must appear without any manual refresh");
        // Leaving the folder retires the watch.
        s.view = View::QuickAccess;
        sync_watch(&mut s);
        assert!(s.watch.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Regression: cut in one tab, paste in another, switch back — the source
    /// tab must show the file gone without a manual refresh. The snapshot
    /// still draws first (instant tab switch), then the rescan corrects it.
    #[test]
    fn a_move_done_while_a_tab_was_backgrounded_shows_on_switch_back() {
        let base = std::env::temp_dir().join(format!("lyre-tabs-{}", std::process::id()));
        let dir_a = base.join("a");
        let dir_b = base.join("b");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&dir_a).unwrap();
        std::fs::create_dir_all(&dir_b).unwrap();
        std::fs::write(dir_a.join("moved.txt"), b"x").unwrap();
        let mut s = init();
        s.waker = Some(std::sync::Arc::new(|| {}));
        s.view = View::Files;
        s.root = dir_a.clone();
        s.entries = scan(&dir_a).0;
        refresh_visible(&mut s);
        s.tabs = vec![capture_tab(&s)];
        s.active_tab = 0;
        s.root = dir_b.clone();
        s.entries = scan(&dir_b).0;
        refresh_visible(&mut s);
        s.tabs.push(capture_tab(&s));
        s.active_tab = 1;
        // The paste's move lands while tab A is backgrounded and unwatched.
        std::fs::rename(dir_a.join("moved.txt"), dir_b.join("moved.txt")).unwrap();
        switch_tab(&mut s, 0);
        assert!(
            s.entries.iter().any(|e| e.name == "moved.txt"),
            "the saved listing must draw first, instantly"
        );
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        let mut gone = false;
        while Instant::now() < deadline {
            drain_watch(&mut s);
            if !s.entries.iter().any(|e| e.name == "moved.txt") {
                gone = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(gone, "switching back must rescan what happened while the tab was away");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// The address editor resolves relative paths against the folder on screen,
    /// opens absolute paths, answers to the virtual places' names, and keeps
    /// the editor open with a notice when the typed path is not a folder.
    #[test]
    fn address_commit_covers_relative_absolute_virtual_and_missing() {
        let base = std::env::temp_dir().join(format!("lyre-address-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("sub")).unwrap();
        let mut s = init();
        s.view = View::Files;
        s.root = base.clone();
        s.entries = scan(&base).0;
        refresh_visible(&mut s);
        s.address_edit = Some(TextEdit::new("sub"));
        commit_address(&mut s);
        assert_eq!(s.root, base.join("sub"));
        assert!(s.address_edit.is_none());
        s.address_edit = Some(TextEdit::new(base.to_string_lossy().into_owned()));
        commit_address(&mut s);
        assert_eq!(s.root, base);
        s.address_edit = Some(TextEdit::new("missing"));
        commit_address(&mut s);
        assert!(s.address_edit.is_some(), "a bad path keeps the editor for correction");
        assert!(!s.notice.is_empty());
        s.address_edit = Some(TextEdit::new("Quick Access"));
        commit_address(&mut s);
        assert!(matches!(s.view, View::QuickAccess));
        // "Home" is the home folder itself now, so it opens as a folder rather
        // than as the landing page.
        if let Some(home) = home_dir().filter(|home| home.is_dir()) {
            s.address_edit = Some(TextEdit::new("Home"));
            commit_address(&mut s);
            assert!(matches!(s.view, View::Files));
            assert!(same_path(&s.root, &home));
        }
        s.address_edit = Some(TextEdit::new("This PC"));
        commit_address(&mut s);
        assert!(matches!(s.view, View::ThisPc));
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Every breadcrumb names the prefix path it opens, on both path flavours,
    /// and the virtual places offer their single label instead.
    #[test]
    fn crumbs_carry_the_prefix_path_they_open() {
        let mut s = init();
        s.view = View::Files;
        s.root = if cfg!(windows) {
            PathBuf::from("C:\\a\\b\\c")
        } else {
            PathBuf::from("/a/b/c")
        };
        let segs = crumb_segments(&s);
        let names: Vec<&str> = segs.iter().map(|(n, _)| n.as_str()).collect();
        if cfg!(windows) {
            assert_eq!(names, vec!["C:", "a", "b", "c"]);
            assert_eq!(segs[0].1, PathBuf::from("C:\\"));
            assert_eq!(segs[2].1, PathBuf::from("C:\\a\\b"));
        } else {
            assert_eq!(names, vec!["/", "a", "b", "c"]);
            assert_eq!(segs[0].1, PathBuf::from("/"));
            assert_eq!(segs[2].1, PathBuf::from("/a/b"));
        }
        s.view = View::QuickAccess;
        assert_eq!(crumb_segments(&s)[0].0, "Quick Access");
        s.view = View::ThisPc;
        assert_eq!(crumb_segments(&s)[0].0, "This PC");
        s.view = View::Gallery;
        assert_eq!(crumb_segments(&s)[0].0, "Gallery");
    }

    /// Refreshing a virtual place must keep that place on screen. These pages
    /// have no folder of their own, so replacing their listing from a stale
    /// root used to show the last real folder instead.
    #[test]
    fn refreshing_a_virtual_place_keeps_the_place() {
        let dir = std::env::temp_dir().join(format!("lyre-virtual-refresh-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let mut s = init();
        s.view = View::Files;
        s.root = dir.clone();
        for (index, name) in [(2u8, "Quick Access"), (9, "This PC"), (11, "Recycle Bin")] {
            let _ = name;
            navigate(&mut s, index as usize);
            let view = s.view;
            let root = s.root.clone();
            let tab = s.tab.clone();
            let crumbs = s.crumbs.clone();
            refresh_folder(&mut s);
            assert!(s.view == view, "view changed after refresh of {name}");
            assert_eq!(s.root, root, "root changed after refresh of {name}");
            assert_eq!(s.tab, tab, "tab changed after refresh of {name}");
            assert_eq!(s.crumbs, crumbs, "crumbs changed after refresh of {name}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A folder scan still in flight when a virtual page opens must not swap
    /// that page's listing for the folder it was reading.
    #[test]
    fn a_pending_folder_scan_does_not_replace_a_virtual_page() {
        let mut s = init();
        let folder = std::env::temp_dir().join(format!("lyre-stale-scan-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&folder);
        s.view = View::Files;
        s.root = folder.clone();
        s.scan_want = Some(folder.clone());
        let (tx, rx) = std::sync::mpsc::channel();
        s.scan_rx = Some(rx);
        tx.send(ScanMsg::Done(Box::new(ScanDone {
            path: folder.clone(),
            entries: vec![make_entry("stale.txt", "today", "Text", "1 KB", Kind::Text)],
            scan_ms: 0.0,
            cancelled: false,
        })))
        .unwrap();

        navigate(&mut s, 9); // This PC
        let before = s.entries.len();
        drain_scan(&mut s);
        assert_eq!(s.entries.len(), before, "the stale folder listing was ignored");
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// The bin is a fixed rail place: its index opens a real listing built from
    /// the platform's bin records, and it is not one of the hideable folders.
    #[test]
    fn the_recycle_bin_is_a_permanent_rail_place() {
        let mut s = init();
        navigate(&mut s, Place::RecycleBin.index());
        assert!(s.view == View::RecycleBin, "the rail index opens the bin");
        assert_eq!(s.tab, "Recycle Bin");
        assert_eq!(s.entries.len(), s.bin_items.len(), "one row per bin record");
        assert!(!(3..=8).contains(&Place::RecycleBin.index()), "not a hideable folder");
    }

    /// A folded breadcrumb's key carries the full segment index, so a drop on
    /// the displayed deepest folder resolves to that folder even when an
    /// earlier folder has the same name.
    #[test]
    fn a_folded_crumb_drop_resolves_to_the_displayed_folder() {
        let mut s = init();
        s.view = View::Files;
        s.root = if cfg!(windows) {
            PathBuf::from("C:\\Users\\bob\\Downloads\\Folder 1\\Folder 2\\Folder 1")
        } else {
            PathBuf::from("/home/bob/Downloads/Folder 1/Folder 2/Folder 1")
        };
        let segs = crumb_segments(&s);
        assert!(segs.len() > 5, "this path folds");
        let deepest = segs.len() - 1;
        assert_eq!(segs[deepest].0, segs[deepest - 2].0, "the name repeats");
        let (_, target) = parse_drop_target(&s, &format!("window/breadcrumb/crumb-{deepest}"));
        assert_eq!(target, Some(DropTarget::Folder(segs[deepest].1.clone())));
    }

    /// The reported bug: This PC was left selected beside the pinned folder
    /// that had replaced it, because the rail lit whichever row was last
    /// pressed and nothing cleared it. Selection now comes from the location,
    /// so opening a folder takes the one lit row with it.
    #[test]
    fn one_place_at_a_time() {
        let mut s = init();
        let pinned = std::env::temp_dir().join("lyre-place-test");
        s.pinned = vec![pinned.to_string_lossy().into_owned()];

        navigate(&mut s, 9);
        assert_eq!(place_of(s.view, &s.root), Place::ThisPc);

        // What a press on the pinned row does, without a disk behind it.
        s.view = View::Files;
        s.root = pinned.clone();
        assert_eq!(
            place_of(s.view, &s.root),
            Place::Folder,
            "the pinned folder is not This PC, so This PC cannot stay selected"
        );
        // And the pin is only selected while the window is in that folder.
        s.root = std::env::temp_dir();
        assert!(
            !same_path(&s.root, &pinned),
            "a folder that is not the pin leaves it unselected"
        );
    }

    /// A folder pinned twice, once with a trailing separator or in another
    /// case, drew two rows that both looked selected. One folder answers to one
    /// pin, and a restored list folds the repeats.
    #[test]
    fn a_folder_pinned_twice_selects_once() {
        let folder = std::env::temp_dir().join("lyre-pin-test");
        let spelled = folder.to_string_lossy().into_owned();
        let again = format!("{spelled}{}", std::path::MAIN_SEPARATOR);
        assert!(same_text_path(&spelled, &again), "a trailing separator is the same folder");
        assert_eq!(unique_paths(vec![spelled.clone(), again]).len(), 1);
        // The rail selects the first row whose path matches, and only one.
        let pins = unique_paths(vec![spelled.clone(), spelled]);
        let owner = pins
            .iter()
            .position(|path| same_path(Path::new(path), &folder));
        assert_eq!(owner, Some(0));
        assert_eq!(pins.len(), 1);
    }

    /// Up out of This PC went to `C:\Users\<name>`, which shows the folder the
    /// place had replaced rather than anything above This PC. A place that is
    /// not a folder has nowhere to go up to.
    #[test]
    fn up_does_not_leave_a_place() {
        let mut s = init();
        for fixture in [Fixture::ThisPc, Fixture::QuickAccess] {
            load(&mut s, fixture);
            let root = s.root.clone();
            assert!(!can_go_up(&s), "a place is not in a folder");
            go_up(&mut s);
            assert!(s.root == root, "Up moved out of a place");
            assert!(!s.notice.is_empty(), "Up said nothing");
        }
    }

    /// Home is the home folder itself: a real place with its own breadcrumbs,
    /// its own Up, and its own name in the tab.
    #[test]
    fn home_is_the_home_folder() {
        let Some(home) = home_dir().filter(|home| home.is_dir()) else { return };
        let mut s = init();
        open_home(&mut s);
        assert!(matches!(s.view, View::Files), "Home is a folder, not a page");
        assert!(same_path(&s.root, &home));
        assert_eq!(s.tab, "Home");
        assert_eq!(place_of(s.view, &s.root), Place::Home);
        let crumbs = crumb_segments(&s);
        assert_eq!(
            crumbs.last().map(|(name, _)| name.as_str()),
            home.file_name().and_then(|name| name.to_str()),
            "the crumbs are the real path, not a place label"
        );
    }

    /// A tab carries the search it started, and only it: switching tabs put the
    /// leaving tab's hits under the arriving one, and carried a drag across.
    #[test]
    fn a_tab_does_not_carry_its_search_or_its_drag_to_the_next() {
        let mut s = init();
        let base = std::env::temp_dir().join(format!("lyre-tab-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        new_tab(&mut s);
        set_location(&mut s, base.clone());
        s.searching = true;
        s.search_hits = vec![search::Hit { entry: s.entries.first().cloned().unwrap_or_else(|| {
            make_entry("hit.txt", "", "Text Document", "1 KB", Kind::Text)
        }), score: 1, indices: vec![] }];
        s.drag = Some(DragState {
            paths: vec!["a.txt".into()],
            at: (10.0, 10.0),
            shift: false,
            target: None,
            target_key: String::new(),
            mode: fileops::Mode::Copy,
        });
        switch_tab(&mut s, 0);
        assert!(!s.searching, "the leaving tab's search is over");
        assert!(s.search_hits.is_empty(), "and its hits are gone");
        assert!(s.drag.is_none(), "a drag aimed at the leaving tab does not survive");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// This PC reads its drives off the UI thread, since a network drive that
    /// went away across sleep can take tens of seconds to answer. A read still
    /// running is not started again, and its answer keeps the selected card.
    #[test]
    fn volumes_are_read_off_the_ui_thread_one_read_at_a_time() {
        let vol = |path: &str| volumes::Volume {
            path: PathBuf::from(path),
            label: String::new(),
            kind: volumes::VolumeKind::Fixed,
            free: 0,
            total: 0,
        };
        let mut s = init();
        s.waker = Some(std::sync::Arc::new(|| {}));
        s.view = View::ThisPc;
        s.volumes = vec![vol("D")];
        s.volumes_selected = Some(0);
        let (tx, rx) = std::sync::mpsc::channel();
        s.volumes_rx = Some(rx);
        refresh_volumes(&mut s);
        assert_eq!(s.volumes.len(), 1, "a read in flight is not done again in place");
        assert!(!drain_volumes(&mut s), "nothing has answered yet");
        tx.send(vec![vol("C"), vol("D")]).unwrap();
        assert!(drain_volumes(&mut s), "the read started before is the one that lands");
        assert!(s.volumes_rx.is_none());
        assert_eq!(s.volumes.len(), 2);
        assert_eq!(s.volumes_selected, Some(1), "the selected card follows its drive");
        assert_eq!(s.count, 2);
        refresh_volumes(&mut s);
        assert!(s.volumes_rx.is_some(), "with an event loop to wake, a read runs on a worker");
    }

    /// One volume moves, across volumes copies, and Shift inverts whichever
    /// the volumes decided — the old app's rule, kept.
    #[test]
    fn drag_effect_follows_volumes_and_shift_inverts() {
        let mut s = init();
        s.volumes = vec![
            volumes::Volume {
                path: PathBuf::from(if cfg!(windows) { "C:\\" } else { "/" }),
                label: String::new(),
                kind: volumes::VolumeKind::Fixed,
                free: 0,
                total: 0,
            },
            volumes::Volume {
                path: PathBuf::from(if cfg!(windows) { "D:\\" } else { "/mnt/usb" }),
                label: String::new(),
                kind: volumes::VolumeKind::Removable,
                free: 0,
                total: 0,
            },
        ];
        let src = vec![if cfg!(windows) { "C:\\docs\\a.txt".to_string() } else { "/docs/a.txt".to_string() }];
        let same = DropTarget::Folder(PathBuf::from(if cfg!(windows) { "C:\\other" } else { "/other" }));
        let cross = DropTarget::Folder(PathBuf::from(if cfg!(windows) { "D:\\drop" } else { "/mnt/usb/drop" }));
        assert_eq!(drop_mode(&s, &src, Some(&same), false), fileops::Mode::Cut);
        assert_eq!(drop_mode(&s, &src, Some(&cross), false), fileops::Mode::Copy);
        assert_eq!(drop_mode(&s, &src, Some(&same), true), fileops::Mode::Copy);
        assert_eq!(drop_mode(&s, &src, Some(&cross), true), fileops::Mode::Cut);
    }

    /// Every place a drop can land is readable from the element key path the
    /// hit test returns, including a tab's close button and the favorites list.
    #[test]
    fn drop_targets_parse_from_key_paths() {
        let base = std::env::temp_dir().join(format!("lyre-drag-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("zdir")).unwrap();
        std::fs::write(base.join("a.txt"), b"x").unwrap();
        let mut s = init();
        s.view = View::Files;
        s.root = base.clone();
        s.entries = scan(&base).0;
        refresh_visible(&mut s);
        s.tabs = vec![capture_tab(&s)];
        s.pinned = vec![base.to_string_lossy().into_owned()];
        s.favorites = vec![base.to_string_lossy().into_owned()];
        let (key, target) = parse_drop_target(&s, &format!("window/list-area/viewport/rows/{}/#0/#1", base.join("zdir").to_string_lossy()));
        assert!(key.starts_with("row:"));
        assert_eq!(target, Some(DropTarget::Folder(base.join("zdir"))));
        let (key, target) = parse_drop_target(&s, "main/rows/row-0/name");
        assert!(key.starts_with("row:"));
        assert_eq!(target, Some(DropTarget::Folder(base.join("zdir"))));
        let (_, target) = parse_drop_target(&s, "main/tabs/tab-0/tab-close-0");
        assert_eq!(target, Some(DropTarget::Tab(0)));
        let (_, target) = parse_drop_target(&s, "main/rail/pinned-0");
        assert_eq!(target, Some(DropTarget::Folder(base.clone())));
        let (_, target) = parse_drop_target(&s, "main/home/list-0");
        assert_eq!(target, Some(DropTarget::Folder(base.clone())));
        let (key, target) = parse_drop_target(&s, "main/rows");
        assert_eq!(key, "");
        assert_eq!(target, None);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// An OS drag hovering the window lights the same target an internal drag
    /// would — the round-trip drag's folder highlight — and a leave clears it.
    #[test]
    fn os_hover_lights_the_drop_target_and_clears() {
        let base = std::env::temp_dir().join(format!("lyre-oshover-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("zdir")).unwrap();
        std::fs::write(base.join("a.txt"), b"x").unwrap();
        let mut s = init();
        s.view = View::Files;
        s.root = base.clone();
        s.entries = scan(&base).0;
        refresh_visible(&mut s);
        let row_path = format!("window/list-area/viewport/rows/{}/#0/#1", base.join("zdir").to_string_lossy());
        let key = os_hover_key(&s, Some(&row_path)).unwrap();
        assert_eq!(key, format!("row:{}", base.join("zdir").to_string_lossy()));
        s.os_hover = Some(key.clone());
        assert!(drop_hot(&s, &key));
        assert!(!drop_hot(&s, "tab-0"));
        // Unkeyed space (the list background) lights nothing, as internal drags.
        assert_eq!(os_hover_key(&s, Some("main/rows")), None);
        assert_eq!(os_hover_key(&s, None), None);
        s.os_hover = None;
        assert!(!drop_hot(&s, &key));
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Moving onto the folder the items already live in does nothing; a copy
    /// onto a name that exists asks about the conflict instead of overwriting.
    #[test]
    fn drop_noops_in_place_and_asks_about_conflicts() {
        let base = std::env::temp_dir().join(format!("lyre-drop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(base.join("a.txt"), b"x").unwrap();
        let mut s = init();
        s.view = View::Files;
        s.root = base.clone();
        s.entries = scan(&base).0;
        refresh_visible(&mut s);
        let drag = |target: DropTarget, mode: fileops::Mode| DragState {
            paths: vec![base.join("a.txt").to_string_lossy().into_owned()],
            at: (0.0, 0.0),
            shift: false,
            target: Some(target),
            target_key: String::new(),
            mode,
        };
        s.drag = Some(drag(DropTarget::Background, fileops::Mode::Cut));
        finish_drag(&mut s);
        assert!(s.transfer.is_none(), "moving within the same folder must do nothing");
        assert!(s.dialog.is_none());
        s.drag = Some(drag(DropTarget::Folder(base.clone()), fileops::Mode::Copy));
        finish_drag(&mut s);
        assert!(matches!(s.dialog, Some(Dialog::PasteConflict { .. })));
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A drop onto another folder really moves the file and refreshes the
    /// listing, through the same worker paste uses.
    #[test]
    fn dropping_onto_a_folder_moves_the_file() {
        let base = std::env::temp_dir().join(format!("lyre-dropmove-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("dest")).unwrap();
        std::fs::write(base.join("a.txt"), b"x").unwrap();
        let mut s = init();
        s.view = View::Files;
        s.root = base.clone();
        s.entries = scan(&base).0;
        refresh_visible(&mut s);
        s.drag = Some(DragState {
            paths: vec![base.join("a.txt").to_string_lossy().into_owned()],
            at: (0.0, 0.0),
            shift: false,
            target: Some(DropTarget::Folder(base.join("dest"))),
            target_key: String::new(),
            mode: fileops::Mode::Cut,
        });
        finish_drag(&mut s);
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        while s.transfer.is_some() && Instant::now() < deadline {
            drain_op(&mut s);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        drain_op(&mut s);
        assert!(base.join("dest/a.txt").exists(), "the drop must move the file");
        assert!(!base.join("a.txt").exists());
        assert!(!s.entries.iter().any(|e| e.name == "a.txt"), "the listing must refresh");
        let _ = std::fs::remove_dir_all(&base);
    }
}

#[cfg(test)]
mod click_tests {
    use super::*;

    /// A band drawn while scrolled must start at the pointer, not one scroll
    /// offset above it, and must select the rows it visually covers.
    #[test]
    fn a_marquee_on_a_scrolled_list_selects_the_rows_under_it() {
        let mut s = init();
        s.view = View::Files;
        s.viewport_rect.set([0.0, 100.0, 800.0, 400.0]);
        // The list is scrolled down; the row under the pointer is drawn at y=130.
        s.scroll_off.set(120.0);
        s.marquee_rects.replace(vec![[0.0, 130.0, 100.0, 150.0]]);
        s.entries = vec![crate::Entry {
            name: "one.txt".into(),
            path: "/x/one.txt".into(),
            is_dir: false,
            size: 0,
            modified: String::new(),
            modified_at: None,
            type_label: "Text".into(),
            kind: crate::Kind::Text,
            hidden: false,
            system: false,
            fixture: false,
            fixture_size: String::new(),
        }];
        refresh_visible(&mut s);
        // Pointer at window y=140 -> viewport-local y=40.
        s.marquee = Some(Marquee {
            x0: 10.0,
            y0: 40.0,
            x1: 60.0,
            y1: 80.0,
            base: Vec::new(),
            auto_scroll: 0,
        });
        apply_marquee(&mut s);
        assert_eq!(s.selected, vec![0], "the row under the band is selected");
    }

    /// What hangs past the right edge of a window this size.
    fn past_the_edge(width: f32, height: f32, prepare: impl Fn(&mut App)) -> Vec<(String, [f32; 4])> {
        let mut rt = rune::Runtime::new(init(), view, (width, height), rune::Env::new(true, 1.0));
        // The harness draws no paint pass, so the window's own measurement never
        // lands in the cell the layout reads; a real window fills it on its first
        // frame. Prime it so this measures the narrow case and not the fallback.
        rt.state.rect_window.set([0.0, 0.0, width, height]);
        rt.update(|s, _tx| {
            prepare(s);
            s.rect_window.set([0.0, 0.0, width, height]);
        });
        // The first frame measures the window; the second lays out for it.
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        rt.elements()
            .into_iter()
            .filter_map(|e| {
                let key = e.key?;
                // A scroll view lays its contents out past the edge on purpose;
                // everything else belongs inside the window.
                (e.rect[0] + e.rect[2] > width + 0.5 && !key.contains("viewport"))
                    .then_some((key, e.rect))
            })
            .collect()
    }

    /// The reported bug: at a narrow window the Quick Access tiles ran off the
    /// right edge, and a long file name was drawn over the date beside it.
    #[test]
    fn nothing_hangs_past_the_edge_of_a_narrow_window() {
        for width in [MIN_W, 420.0, 520.0, 620.0, 700.0, 760.0] {
            for page in 0..3 {
                let past = past_the_edge(width, 300.0, |s| match page {
                    0 => load(s, Fixture::QuickAccess),
                    1 => load(s, Fixture::Downloads),
                    _ => {
                        navigate(s, 9);
                    }
                });
                assert!(past.is_empty(), "page {page} hangs past {width}: {past:?}");
            }
        }
    }

    /// The dialog draws one button per entry of the list the keyboard walks, so
    /// the two can never offer different things.
    #[test]
    fn the_dialog_draws_the_buttons_the_keyboard_walks() {
        let mut rt = runtime();
        // Opened through `update` so the runtime knows the frame is out of date.
        rt.update(|s, _tx| {
            open_dialog(s, Dialog::Delete { permanent: true, paths: vec![PathBuf::from("/nowhere")] });
        });
        rt.frame(0.0);
        let elements = rt.elements();
        let drawn = elements
            .iter()
            .filter(|e| e.key.as_deref().is_some_and(|k| k.starts_with("dialog-button-")))
            .count();
        assert_eq!(
            drawn,
            dialog_buttons(rt.state.dialog.as_ref()).len(),
            "every button of the dialog is on screen"
        );
        // And the row is where a hand expects it: both buttons in one band.
        let cancel = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("dialog-button-0"))
            .expect("the first button");
        assert!(cancel.rect[2] > 0.0 && cancel.rect[3] > 0.0, "and has a size to press");
    }

    /// The reported bug: a rubber band could be started to the right of the
    /// rows but not below them, because the handler sat on the rows themselves
    /// and the empty space under them belonged to the scrolling area.
    #[test]
    fn a_rubber_band_starts_from_the_empty_space_below_the_rows() {
        let mut rt = rune::Runtime::new(init(), view, (1000.0, 800.0), rune::Env::new(true, 1.0));
        rt.state.rect_window.set([0.0, 0.0, 1000.0, 800.0]);
        rt.update(|s, _tx| {
            load(s, Fixture::Downloads);
            s.mode = Mode::Details;
            s.rect_window.set([0.0, 0.0, 1000.0, 800.0]);
            clear_selection(s);
        });
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        let rows = rect_of(&rt, "rows");
        // Below the last row, left of the scrollbar: empty list background.
        let (x, y) = (rows[0] + 40.0, rows[1] + rows[3] + 10.0);
        assert!(y < 760.0, "the test needs empty space under the rows");
        rt.pointer_down(x, y);
        rt.pointer_move(x + 60.0, y + 20.0);
        rt.frame(1.0 / 60.0);
        let band = rt.state.marquee.is_some();
        rt.pointer_up(x + 60.0, y + 20.0);
        assert!(band, "a press at {x},{y} in the empty space started nothing");
    }

    /// The reported bug: files could not be dragged at all on Windows. Rune
    /// learned to start OS drags there, and a row's macOS-only `drag_out`
    /// then claimed every press, so the row's own drag never ran. The test
    /// runtime starts OS drags like a Windows or macOS window does.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_drag_from_a_file_row_starts_an_internal_drag() {
        let mut rt = rune::Runtime::new(init(), view, (1000.0, 800.0), rune::Env::new(true, 1.0));
        rt.state.rect_window.set([0.0, 0.0, 1000.0, 800.0]);
        rt.update(|s, _tx| {
            load(s, Fixture::Downloads);
            s.mode = Mode::Details;
            s.rect_window.set([0.0, 0.0, 1000.0, 800.0]);
            clear_selection(s);
        });
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        let row = rect_of(&rt, "row-1");
        let (x, y) = (row[0] + 40.0, row[1] + row[3] * 0.5);
        rt.pointer_down(x, y);
        rt.pointer_move(x + 30.0, y + 10.0);
        rt.pointer_move(x + 60.0, y + 40.0);
        rt.frame(1.0 / 60.0);
        let dragging = rt.state.drag.is_some();
        rt.pointer_up(x + 60.0, y + 40.0);
        assert!(dragging, "a drag from a row at {x},{y} started nothing");
    }

    /// The reported bug: Ctrl+C on a file and Ctrl+V in another app (Discord)
    /// pasted nothing, because the copy only ever reached Lyre's own paste.
    #[test]
    fn copy_and_cut_put_the_files_on_the_system_clipboard() {
        let board = rune::clipboard::memory();
        let mut rt = runtime();
        rt.use_clipboard(&board);
        rt.update(|s, _tx| {
            load(s, Fixture::Downloads);
            select_entry(s, 1);
            copy_selection(s);
        });
        // The window runs poll before every frame; the test runtime does not.
        rt.update(|s, tx| {
            poll(s, 0.0, tx);
        });
        rt.frame(1.0 / 60.0);
        let copied = selected_paths(&rt.state);
        assert!(!copied.is_empty());
        let files = board.content().map(|c| c.files().to_vec()).unwrap_or_default();
        assert_eq!(files, copied, "a copy puts the files on the system clipboard");

        rt.update(|s, _tx| {
            select_entry(s, 2);
            cut_selection(s);
        });
        rt.update(|s, tx| {
            poll(s, 0.0, tx);
        });
        rt.frame(2.0 / 60.0);
        let cut = selected_paths(&rt.state);
        let files = board.content().map(|c| c.files().to_vec()).unwrap_or_default();
        assert_eq!(files, cut, "and so does a cut");
    }

    /// A press on a tab still switches to it now that the tab also answers an
    /// Alt+click, and a press on its close button still closes it.
    #[test]
    fn a_press_on_a_tab_switches_to_it() {
        let mut rt = runtime();
        new_tab(&mut rt.state);
        rt.frame(0.0);
        assert_eq!(rt.state.active_tab, 1, "the new tab is the showing one");
        let tab = rect_of(&rt, "tab-0");
        click_at(&mut rt, tab[0] + 60.0, tab[1] + tab[3] * 0.5);
        assert_eq!(rt.state.active_tab, 0, "the press switched to the first tab");
        assert_eq!(rt.state.tabs.len(), 2, "and did not close anything");
    }

    fn runtime() -> rune::Runtime<App> {
        let mut rt = rune::Runtime::new(init(), view, (1076.0, 600.0), rune::Env::new(true, 1.0));
        rt.frame(0.0);
        rt
    }

    /// The address-bar refresh button takes the same path as F5: refreshing a
    /// virtual page keeps that page instead of jumping to the last folder.
    #[test]
    fn the_refresh_button_keeps_a_virtual_page() {
        let mut rt = runtime();
        rt.update(|s, _| navigate(s, 9)); // This PC
        rt.frame(0.0);
        let r = rect_of(&rt, "refresh");
        click_at(&mut rt, r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        assert!(
            rt.state.view == View::ThisPc,
            "the toolbar refresh must not replace This PC with a folder"
        );
    }

    /// An element's rect as `ElementInfo` reports it: x, y, width, height.
    fn rect_of(rt: &rune::Runtime<App>, key: &str) -> [f32; 4] {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("no element keyed {key}"))
            .rect
    }

    /// A press and release at one point, then the frame after it.
    fn click_at(rt: &mut rune::Runtime<App>, x: f32, y: f32) {
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
    }

    /// The text a tab shows, read from the strip itself rather than from state.
    fn tab_label(rt: &rune::Runtime<App>, index: usize) -> String {
        let prefix = format!("window/tabs/tab-{index}/");
        rt.elements()
            .into_iter()
            .find(|e| e.path.starts_with(&prefix) && e.role == "text")
            .and_then(|e| e.text)
            .unwrap_or_default()
    }

    /// The reported bug: a press on a folder sometimes did not open it, and it
    /// took several presses. Part of the rail row was not pressable at all: the
    /// press lived on the inner body, so the row's padding and the spacer beside
    /// the label took it and did nothing with it.
    #[test]
    fn a_press_anywhere_on_a_rail_row_opens_the_place() {
        let rt = runtime();
        // Home is a folder on every platform, unlike Desktop, which a fresh
        // Linux install does not have.
        let r = rect_of(&rt, "rail-0");
        let (w, h) = (r[2], r[3]);
        for frac in [0.01f32, 0.03, 0.06, 0.1, 0.25, 0.5, 0.75, 0.95, 0.99] {
            let mut rt = runtime();
            click_at(&mut rt, r[0] + w * frac, r[1] + h * 0.5);
            assert!(
                rt.state.view == View::Files,
                "a press at {frac} of the row opened nothing"
            );
        }
    }

    /// The chevron is drawn inside the row and keeps its own press: it expands
    /// the place's list without also navigating to it.
    #[test]
    fn the_rail_chevron_still_only_expands() {
        let mut rt = runtime();
        let row = rect_of(&rt, "rail-9");
        assert!(rt.state.rail_open.is_empty());
        // The chevron is the first child of the row, past its 8 px padding.
        click_at(&mut rt, row[0] + 8.0 + 5.5, row[1] + row[3] * 0.5);
        assert!(
            rt.state.view == View::QuickAccess,
            "a press on the chevron must not open the place"
        );
        assert_eq!(rt.state.rail_open, vec![9], "the chevron expanded the place");
    }

    /// The reported bug: the strip kept saying Quick Access while the window
    /// showed another folder. A tab's name and icon were read from the snapshot
    /// taken when the tab was last left, which only a tab change refreshed.
    #[test]
    fn the_open_tab_follows_where_the_window_is() {
        let mut rt = runtime();
        assert_eq!(tab_label(&rt, 0), "Quick Access");
        let row = rect_of(&rt, "rail-0");
        click_at(&mut rt, row[0] + row[2] * 0.5, row[1] + row[3] * 0.5);
        assert!(rt.state.view == View::Files, "the press opened Home");
        assert_eq!(rt.state.tab, "Home");
        assert_eq!(
            tab_label(&rt, 0),
            "Home",
            "the strip must name the folder on screen, not the tab it was opened at"
        );
    }
    /// The reported bug, through the control the person actually presses: This
    /// PC, then a folder, then Back left the window on whatever folder This PC
    /// had been opened from rather than returning to This PC.
    #[test]
    fn the_back_button_returns_to_this_pc() {
        let mut rt = runtime();
        let pc = rect_of(&rt, "rail-9");
        click_at(&mut rt, pc[0] + pc[2] * 0.5, pc[1] + pc[3] * 0.5);
        assert!(rt.state.view == View::ThisPc, "the press opened This PC");
        // Home is a folder on every platform, unlike Desktop.
        let home = rect_of(&rt, "rail-0");
        click_at(&mut rt, home[0] + home[2] * 0.5, home[1] + home[3] * 0.5);
        assert!(rt.state.view == View::Files, "the second press opened Home");
        let back = rect_of(&rt, "back");
        click_at(&mut rt, back[0] + back[2] * 0.5, back[1] + back[3] * 0.5);
        assert!(
            rt.state.view == View::ThisPc,
            "the Back button must return to This PC"
        );
    }
}

#[cfg(test)]
mod undo_tests {
    use super::*;

    /// A Cut that replaces an item must keep the overwritten bytes so undo
    /// restores them while also putting the cut item back where it came from.
    #[test]
    fn undo_of_cut_replace_restores_the_overwritten_item() {
        let dir = scratch("cut-replace");
        let target = dir.join("target");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("a.txt"), b"precious").unwrap();
        let src = dir.join("in").join("a.txt");
        std::fs::create_dir_all(src.parent().unwrap()).unwrap();
        std::fs::write(&src, b"incoming").unwrap();

        let mut s = open(&dir);
        start_paste(&mut s, fileops::Mode::Cut, fileops::Conflict::Overwrite, vec![src.clone()], target.clone());
        drain_all(&mut s);
        assert_eq!(std::fs::read_to_string(target.join("a.txt")).unwrap(), "incoming");
        assert!(!src.exists(), "the cut source went away");

        undo_last(&mut s);
        assert_eq!(
            std::fs::read_to_string(target.join("a.txt")).ok().as_deref(),
            Some("precious"),
            "undo restores what the replace overwrote"
        );
        assert_eq!(std::fs::read_to_string(&src).ok().as_deref(), Some("incoming"), "and returns the cut item");

        redo_last(&mut s);
        assert_eq!(std::fs::read_to_string(target.join("a.txt")).unwrap(), "incoming");
        assert!(!src.exists(), "redo moves it back again");
        undo_last(&mut s);
        assert_eq!(std::fs::read_to_string(target.join("a.txt")).unwrap(), "precious", "a second undo still works");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Renaming a file to its own name records nothing, so undo is free to
    /// reverse the previous real operation.
    #[test]
    fn a_rename_to_the_same_name_records_no_undo() {
        let dir = scratch("same-rename");
        let file = dir.join("a.txt");
        std::fs::write(&file, b"x").unwrap();
        let mut s = open(&dir);
        let mut edit = TextEdit::default();
        edit.text = "a.txt".into();
        s.dialog = Some(Dialog::Rename { path: file.clone(), edit });
        commit_rename(&mut s);
        assert!(s.undo.is_empty(), "a no-op rename adds no undo step");
        assert!(file.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn drain_all(s: &mut App) {
        for _ in 0..250 {
            drain_op(s);
            if s.transfer.is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// Redo of two replacements of the same target must restore the LAST
    /// replacement, not an earlier one.
    #[test]
    fn redo_of_two_replacements_restores_the_last_one() {
        let dir = scratch("two-replacements");
        let target = dir.join("target");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("x.txt"), b"original").unwrap();
        let a = dir.join("a").join("x.txt");
        let b = dir.join("b").join("x.txt");
        std::fs::create_dir_all(a.parent().unwrap()).unwrap();
        std::fs::create_dir_all(b.parent().unwrap()).unwrap();
        std::fs::write(&a, b"from-a").unwrap();
        std::fs::write(&b, b"from-b").unwrap();

        let mut s = open(&dir);
        start_paste(&mut s, fileops::Mode::Copy, fileops::Conflict::Overwrite, vec![a, b], target.clone());
        drain_all(&mut s);
        assert_eq!(std::fs::read_to_string(target.join("x.txt")).unwrap(), "from-b");

        undo_last(&mut s);
        assert_eq!(std::fs::read_to_string(target.join("x.txt")).unwrap(), "original");
        redo_last(&mut s);
        assert_eq!(std::fs::read_to_string(target.join("x.txt")).unwrap(), "from-b", "the last replacement wins after redo");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Undo then redo of a paste that both overwrote an item and added a new
    /// one must bring back both, not just the overwritten one.
    #[test]
    fn a_mixed_replace_survives_undo_and_redo() {
        let dir = scratch("mixed-redo");
        let target = dir.join("target");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("a.txt"), b"old").unwrap();
        let src_a = dir.join("in").join("a.txt");
        let src_b = dir.join("in").join("b.txt");
        std::fs::create_dir_all(src_a.parent().unwrap()).unwrap();
        std::fs::write(&src_a, b"new").unwrap();
        std::fs::write(&src_b, b"extra").unwrap();

        let mut s = open(&dir);
        start_paste(&mut s, fileops::Mode::Copy, fileops::Conflict::Overwrite, vec![src_a, src_b], target.clone());
        drain_all(&mut s);
        assert_eq!(std::fs::read_to_string(target.join("a.txt")).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(target.join("b.txt")).unwrap(), "extra");

        undo_last(&mut s);
        assert_eq!(std::fs::read_to_string(target.join("a.txt")).unwrap(), "old", "undo restores what was replaced");
        assert!(!target.join("b.txt").exists(), "undo removes the fresh copy");
        redo_last(&mut s);
        assert_eq!(std::fs::read_to_string(target.join("a.txt")).unwrap(), "new", "redo restores the replaced item");
        assert_eq!(std::fs::read_to_string(target.join("b.txt")).unwrap(), "extra", "and the new one too");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lyre-undo-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A window on `dir`, with nothing on the undo stack.
    fn open(dir: &Path) -> App {
        let mut s = init();
        s.view = View::Files;
        s.root = dir.to_path_buf();
        s.undo.clear();
        s.redo.clear();
        s
    }

    fn wait(s: &mut App) {
        for _ in 0..250 {
            drain_op(s);
            if s.transfer.is_none() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("the operation did not finish");
    }

    fn rename_to(path: &Path, name: &str) -> Dialog {
        let mut edit = TextEdit::default();
        edit.text = name.into();
        Dialog::Rename { path: path.to_path_buf(), edit }
    }

    #[test]
    fn undo_puts_a_renamed_file_back_and_redo_renames_it_again() {
        let dir = scratch("rename");
        let before = dir.join("before.txt");
        std::fs::write(&before, b"x").unwrap();
        let mut s = open(&dir);
        s.dialog = Some(rename_to(&before, "after.txt"));
        commit_rename(&mut s);
        assert!(dir.join("after.txt").exists(), "it was renamed");

        undo_last(&mut s);
        assert!(before.exists(), "the old name is back");
        assert!(!dir.join("after.txt").exists(), "and the new one is gone");

        redo_last(&mut s);
        assert!(dir.join("after.txt").exists(), "redo renamed it again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn undoing_a_rename_does_not_write_over_a_newer_file() {
        let dir = scratch("renameblock");
        let from = dir.join("a.txt");
        let to = dir.join("b.txt");
        std::fs::write(&to, b"renamed").unwrap();
        std::fs::write(&from, b"newer").unwrap();
        let stepped = take_back(&Undo::Rename { from: from.clone(), to: to.clone() });
        assert!(stepped.error.is_some(), "the step refuses rather than overwriting");
        assert_eq!(std::fs::read_to_string(&from).unwrap(), "newer", "the newer file is untouched");
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "renamed", "the renamed file stays put");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn undoing_a_move_does_not_write_over_a_newer_file() {
        let dir = scratch("moveblock");
        let from = dir.join("a.txt");
        let to = dir.join("b.txt");
        std::fs::write(&to, b"moved").unwrap();
        std::fs::write(&from, b"newer").unwrap();
        let action = Undo::Moved { pairs: vec![(from.clone(), to.clone())], replaced: Vec::new() };
        let stepped = take_back(&action);
        assert!(stepped.error.is_some(), "the step refuses rather than overwriting");
        assert_eq!(std::fs::read_to_string(&from).unwrap(), "newer", "the newer file is untouched");
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "moved", "the moved file stays put");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn redoing_a_delete_records_the_new_deletion() {
        let dir = scratch("redotrash");
        let file = dir.join("a.txt");
        std::fs::write(&file, b"x").unwrap();
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let first = fileops::delete(
            fileops::DeleteMode::Trash,
            std::slice::from_ref(&file),
            &cancel,
            |_| true,
        );
        let first_when = first.trashed[0].when;
        let action = Undo::Trashed { items: first.trashed };
        let back = take_back(&action);
        assert!(back.error.is_none(), "the delete is taken back: {:?}", back.error);
        assert!(file.exists(), "and the file is back");

        let redone = put_back(&action);
        assert!(redone.error.is_none(), "the delete is done again: {:?}", redone.error);
        assert!(!file.exists(), "and the file is gone again");
        let Some(Undo::Trashed { items }) = redone.went else {
            panic!("the redo records a deletion");
        };
        assert_eq!(items.len(), 1);
        assert!(items[0].when > first_when, "the record is the new deletion's, not the first one's");
        let restored = take_back(&Undo::Trashed { items });
        assert!(restored.error.is_none(), "the new record takes it back: {:?}", restored.error);
        assert!(file.exists(), "and the file comes back out");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn undo_takes_a_new_folder_away_and_redo_makes_it_again() {
        let dir = scratch("folder");
        let mut s = open(&dir);
        let mut edit = TextEdit::default();
        edit.text = "made".into();
        s.dialog = Some(Dialog::NewFolder { parent: dir.clone(), edit });
        commit_new_folder(&mut s);
        assert!(dir.join("made").is_dir(), "the folder was made");

        undo_last(&mut s);
        assert!(!dir.join("made").exists(), "undo took it away");

        redo_last(&mut s);
        assert!(dir.join("made").is_dir(), "redo made it again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn undo_takes_a_new_file_away_only_while_it_is_empty() {
        let dir = scratch("newfile");
        let mut s = open(&dir);
        begin_new_file(&mut s);
        let Some(Dialog::NewFile { edit, .. }) = s.dialog.as_ref() else {
            panic!("the new file dialog opened");
        };
        assert_eq!(edit.text, "New file.txt");
        assert_eq!((edit.anchor, edit.focus), (0, "New file".len()), "the name is selected, not the extension");
        commit_new_file(&mut s);
        let made = dir.join("New file.txt");
        assert!(made.is_file(), "the file was made");

        undo_last(&mut s);
        assert!(!made.exists(), "undo took the empty file away");
        redo_last(&mut s);
        assert!(made.is_file(), "redo made it again");

        std::fs::write(&made, b"typed since").unwrap();
        undo_last(&mut s);
        assert_eq!(std::fs::read(&made).unwrap(), b"typed since", "undo keeps a file with something in it");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn undo_takes_a_copy_away_and_redo_copies_it_again() {
        let source = scratch("copy-src");
        let target = scratch("copy-dst");
        let file = source.join("kept.txt");
        std::fs::write(&file, b"hello").unwrap();
        let mut s = open(&target);
        start_paste(&mut s, fileops::Mode::Copy, fileops::Conflict::Rename, vec![file], target.clone());
        wait(&mut s);
        assert!(target.join("kept.txt").exists(), "the copy landed");

        undo_last(&mut s);
        assert!(!target.join("kept.txt").exists(), "undo took the copy away");
        assert!(source.join("kept.txt").exists(), "and left the original");

        redo_last(&mut s);
        assert_eq!(
            std::fs::read_to_string(target.join("kept.txt")).unwrap(),
            "hello",
            "redo copied it again"
        );
        let _ = std::fs::remove_dir_all(&source);
        let _ = std::fs::remove_dir_all(&target);
    }

    #[test]
    fn undo_moves_a_cut_file_back_and_redo_moves_it_again() {
        let source = scratch("move-src");
        let target = scratch("move-dst");
        let file = source.join("moved.txt");
        std::fs::write(&file, b"x").unwrap();
        let mut s = open(&target);
        start_paste(&mut s, fileops::Mode::Cut, fileops::Conflict::Rename, vec![file.clone()], target.clone());
        wait(&mut s);
        assert!(target.join("moved.txt").exists(), "the file moved");
        assert!(!file.exists(), "and left where it was");

        undo_last(&mut s);
        assert!(file.exists(), "undo moved it back");
        assert!(!target.join("moved.txt").exists());

        redo_last(&mut s);
        assert!(target.join("moved.txt").exists(), "redo moved it again");
        let _ = std::fs::remove_dir_all(&source);
        let _ = std::fs::remove_dir_all(&target);
    }

    /// Doing something new drops what could have been redone: those steps belong
    /// to a branch that no longer exists.
    #[test]
    fn a_new_operation_drops_the_redo_steps() {
        let dir = scratch("branch");
        let file = dir.join("a.txt");
        std::fs::write(&file, b"x").unwrap();
        let mut s = open(&dir);
        s.dialog = Some(rename_to(&file, "b.txt"));
        commit_rename(&mut s);
        undo_last(&mut s);
        assert_eq!(s.redo.len(), 1, "the rename is there to redo");

        let mut edit = TextEdit::default();
        edit.text = "fresh".into();
        s.dialog = Some(Dialog::NewFolder { parent: dir.clone(), edit });
        commit_new_folder(&mut s);
        assert!(s.redo.is_empty(), "the new folder dropped it");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With nothing to take back, Ctrl+Z says so rather than doing something.
    #[test]
    fn undo_with_nothing_to_undo_says_so() {
        let dir = scratch("empty");
        let mut s = open(&dir);
        undo_last(&mut s);
        assert_eq!(s.notice, "Nothing to undo");
        assert!(s.undo.is_empty() && s.redo.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The reported wish: a delete goes to the trash and comes back out of it.
    #[test]
    fn undo_brings_a_deleted_file_back_out_of_the_trash() {
        let dir = scratch("trash");
        let file = dir.join("gone.txt");
        std::fs::write(&file, b"content").unwrap();
        let mut s = open(&dir);
        s.entries = scan(&dir).0;
        s.visible = (0..s.entries.len()).collect();
        select_all(&mut s);
        start_delete(&mut s, fileops::DeleteMode::Trash, vec![file.clone()]);
        wait(&mut s);
        if file.exists() {
            // A machine whose bin is turned off cannot delete this way at all.
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        assert_eq!(s.undo.len(), 1, "the delete is on the undo stack");

        undo_last(&mut s);
        assert!(file.exists(), "undo brought it back out of the trash");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "content");

        redo_last(&mut s);
        assert!(!file.exists(), "redo deleted it again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The chord itself, through the key handler the window calls.
    #[test]
    fn ctrl_z_takes_it_back_and_ctrl_y_does_it_again() {
        let dir = scratch("keys");
        let before = dir.join("one.txt");
        std::fs::write(&before, b"x").unwrap();
        let chord = |key: Key, shift: bool| KeyEvent {
            key,
            mods: rune::Mods { cmd: true, shift, ..rune::Mods::default() },
        };
        let mut rt = rune::Runtime::new(init(), view, (900.0, 600.0), rune::Env::new(true, 1.0));
        rt.update(|s, _tx| {
            s.view = View::Files;
            s.root = dir.clone();
            s.undo.clear();
            s.redo.clear();
            s.dialog = Some(rename_to(&before, "two.txt"));
            commit_rename(s);
        });

        let undo = chord(Key::Command('z'), false);
        rt.update(|s, tx| assert!(handle_key(s, &undo, tx), "Ctrl+Z is handled"));
        assert!(before.exists(), "Ctrl+Z put the name back");

        let redo = chord(Key::Command('y'), false);
        rt.update(|s, tx| assert!(handle_key(s, &redo, tx), "Ctrl+Y is handled"));
        assert!(dir.join("two.txt").exists(), "Ctrl+Y renamed it again");

        // Ctrl+Shift+Z is the other way to redo.
        let undo = chord(Key::Command('z'), false);
        rt.update(|s, tx| {
            handle_key(s, &undo, tx);
        });
        assert!(before.exists(), "undone again");
        let shift_redo = chord(Key::Command('z'), true);
        rt.update(|s, tx| assert!(handle_key(s, &shift_redo, tx)));
        assert!(dir.join("two.txt").exists(), "Ctrl+Shift+Z redid it");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod paste_tests {
    use super::*;

    /// The note a crash leaves behind is the only thing a windowed build can
    /// say, so it has to name the panic and the line it came from.
    #[test]
    fn a_panic_is_written_to_the_crash_log() {
        let log = crash_log_path();
        let _ = std::fs::remove_file(&log);
        record_panics();
        let raised = std::panic::catch_unwind(|| panic!("probe panic for the log"));
        assert!(raised.is_err(), "the panic was raised");
        let text = std::fs::read_to_string(&log).expect("the log was written");
        assert!(text.contains("probe panic for the log"), "it names the reason: {text}");
        assert!(text.contains("main.rs"), "and the place: {text}");
        let _ = std::fs::remove_file(&log);
    }

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lyre-paste-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Show `dir` with its real contents, and select every row.
    fn open_and_select_all(dir: &Path) -> App {
        let mut s = init();
        s.view = View::Files;
        s.root = dir.to_path_buf();
        s.crumbs = vec![dir.file_name().unwrap_or_default().to_string_lossy().into_owned()];
        s.entries = scan(dir).0;
        s.visible = (0..s.entries.len()).collect();
        select_all(&mut s);
        s
    }

    fn drain_to_end(s: &mut App) {
        for _ in 0..250 {
            drain_op(s);
            if s.transfer.is_none() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("the operation did not finish");
    }

    /// Cut a file and paste it into another folder: the move the person does,
    /// through the same functions the keys and the menu call.
    #[test]
    fn a_cut_and_paste_moves_the_file() {
        let source = scratch("cut-src");
        let target = scratch("cut-dst");
        std::fs::write(source.join("moved.txt"), b"hello").unwrap();

        let mut s = open_and_select_all(&source);
        cut_selection(&mut s);
        assert!(s.clipboard.is_some(), "the file is on the clipboard as a cut");
        assert!(is_cut(&s, &source.join("moved.txt").to_string_lossy()), "and drawn as cut");

        let (sources, mode) = s.clipboard.clone().unwrap();
        paste_into(&mut s, sources, mode, target.clone());
        drain_to_end(&mut s);

        assert!(target.join("moved.txt").exists(), "the file arrived");
        assert!(!source.join("moved.txt").exists(), "and left where it was");
        let _ = std::fs::remove_dir_all(&source);
        let _ = std::fs::remove_dir_all(&target);
    }

    /// Copying onto a name that is taken asks, and "Keep both" writes the copy
    /// beside the original instead of over it.
    #[test]
    fn a_paste_that_collides_asks_and_keeps_both() {
        let dir = scratch("collide");
        std::fs::write(dir.join("same.txt"), b"original").unwrap();

        let mut s = open_and_select_all(&dir);
        copy_selection(&mut s);
        let (sources, mode) = s.clipboard.clone().unwrap();
        paste_into(&mut s, sources, mode, dir.clone());
        assert!(matches!(s.dialog, Some(Dialog::PasteConflict { .. })), "the question is asked");

        press_dialog_button(&mut s, DialogButton::KeepBoth);
        drain_to_end(&mut s);

        assert_eq!(
            std::fs::read_to_string(dir.join("same.txt")).unwrap(),
            "original",
            "the file that was there is untouched"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("same (2).txt")).unwrap(),
            "original",
            "and the copy sits beside it"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A rename in the middle of the listing, then a cut: the selection must not
    /// leave the app holding an index that no longer exists.
    #[test]
    fn a_cut_survives_the_listing_changing_under_it() {
        let dir = scratch("refresh");
        for name in ["a.txt", "b.txt", "c.txt"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        let mut s = open_and_select_all(&dir);
        select_entry(&mut s, 2);
        assert_eq!(s.selected, vec![2]);

        // Another program deletes what was selected and writes something else.
        std::fs::remove_file(dir.join("c.txt")).unwrap();
        apply_refresh(&mut s, watch::Refreshed {
            path: dir.clone(),
            entries: scan(&dir).0,
            scan_ms: 0.0,
        });

        cut_selection(&mut s);
        let copied = s.clipboard.clone();
        let _ = copied;
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod dialog_key_tests {
    use super::*;

    /// A window showing one file, selected, so the delete dialog has a target.
    fn one_selected_file(tag: &str) -> (App, PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("lyre-keys-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("gone.txt");
        std::fs::write(&file, b"x").unwrap();
        let mut s = init();
        s.view = View::Files;
        s.root = dir.clone();
        s.crumbs = vec![dir.file_name().unwrap_or_default().to_string_lossy().into_owned()];
        s.entries = vec![Entry {
            name: "gone.txt".into(),
            path: file.to_string_lossy().into_owned(),
            is_dir: false,
            size: 1,
            modified: String::new(),
            modified_at: None,
            type_label: "Text document".into(),
            kind: classify("gone.txt", false),
            hidden: false,
            system: false,
            fixture: false,
            fixture_size: String::new(),
        }];
        s.visible = vec![0];
        s.selected = vec![0];
        (s, dir, file)
    }

    /// The reported wish: Delete opens the dialog, and Enter confirms it without
    /// the hand leaving the keyboard.
    #[test]
    fn enter_confirms_the_delete_dialog() {
        let (mut s, dir, file) = one_selected_file("confirm");
        begin_delete(&mut s, true);
        assert!(matches!(s.dialog, Some(Dialog::Delete { .. })), "Delete opened the dialog");
        let buttons = dialog_buttons(s.dialog.as_ref());
        assert_eq!(
            dialog_focus_index(&s, buttons.len()),
            dialog_default_focus(&buttons),
            "the keyboard starts on the dialog's primary button"
        );
        assert_eq!(
            buttons[dialog_focus_index(&s, buttons.len())],
            DialogButton::Confirm,
            "which is Delete, so Enter confirms"
        );

        assert!(dialog_key(&mut s, &Key::Enter));
        assert!(s.dialog.is_none(), "the dialog closed");
        for _ in 0..250 {
            drain_op(&mut s);
            if s.transfer.is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(!file.exists(), "Enter deleted the file");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The arrows walk to Cancel, and Enter there stops without deleting.
    #[test]
    fn the_arrows_reach_cancel_and_enter_takes_it() {
        let (mut s, dir, file) = one_selected_file("cancel");
        begin_delete(&mut s, true);
        assert!(dialog_key(&mut s, &Key::Left), "the arrow moved the focus");
        let buttons = dialog_buttons(s.dialog.as_ref());
        assert_eq!(
            buttons[dialog_focus_index(&s, buttons.len())],
            DialogButton::Cancel
        );
        assert!(dialog_key(&mut s, &Key::Enter));
        assert!(s.dialog.is_none(), "Cancel closed the dialog");
        assert!(s.transfer.is_none(), "and started nothing");
        assert!(file.exists(), "the file is untouched");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A dialog with a field in it leaves the keys to that field: Enter submits
    /// through the field itself, and the arrows move the caret.
    #[test]
    fn a_field_in_the_dialog_keeps_its_keys() {
        let (mut s, dir, _file) = one_selected_file("field");
        begin_new_folder(&mut s);
        if let Some(Dialog::NewFolder { edit, .. }) = s.dialog.as_mut() {
            edit.focused = true;
        }
        assert!(!dialog_key(&mut s, &Key::Left), "the field keeps the arrow");
        assert!(!dialog_key(&mut s, &Key::Enter), "and the Enter that submits it");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod tab_close_tests {
    use super::*;

    fn three_tabs() -> App {
        let mut s = init();
        new_tab(&mut s);
        new_tab(&mut s);
        s.active_tab = 0;
        s
    }

    /// Alt+click closes the tab it lands on, as it does in a browser; a plain
    /// click still only switches.
    #[test]
    fn alt_click_closes_the_tab_it_lands_on() {
        let mut s = three_tabs();
        assert_eq!(s.tabs.len(), 3);
        tab_pressed(&mut s, 1, true);
        assert_eq!(s.tabs.len(), 2, "Alt and a press closes the tab");
        tab_pressed(&mut s, 1, false);
        assert_eq!(s.tabs.len(), 2, "a plain press does not close it");
        assert_eq!(s.active_tab, 1, "it switches to that tab instead");
    }

    /// A middle press closes whatever tab it landed on, and nothing when it
    /// landed anywhere else.
    #[test]
    fn a_middle_press_closes_the_tab_under_it() {
        let mut s = three_tabs();
        assert!(close_tab_at_path(&mut s, "main/tabs/tab-1/tab-close-1"));
        assert_eq!(s.tabs.len(), 2, "the tab under the press is gone");
        // The close button is the same target as the tab around it.
        assert!(close_tab_at_path(&mut s, "main/tabs/tab-0/tab-close-0"));
        assert_eq!(s.tabs.len(), 1);
        // Anywhere else is not a tab, so the press does nothing.
        assert!(!close_tab_at_path(&mut s, "main/tabs/rail-0"));
        assert_eq!(s.tabs.len(), 1, "a press off the strip closes nothing");
    }
}

#[cfg(test)]
mod tab_window_tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lyre-tabwin-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The name each tab shows, the showing one from the live state.
    fn names(s: &App) -> Vec<String> {
        (0..s.tabs.len()).map(|i| if i == s.active_tab { s.tab.clone() } else { s.tabs[i].name.clone() }).collect()
    }

    fn with_folders(dirs: &[&Path]) -> App {
        let mut s = init();
        open_folder_tabs(&mut s, dirs.iter().map(|d| d.to_path_buf()).collect());
        s
    }

    #[test]
    fn a_tab_let_go_on_the_strip_lands_between_the_tabs_it_is_over() {
        assert_eq!(tab_slot_at(0.0, 3), 0);
        assert_eq!(tab_slot_at(TAB_STRIP_PAD + 80.0, 3), 0);
        assert_eq!(tab_slot_at(TAB_STRIP_PAD + 100.0, 3), 1);
        assert_eq!(tab_slot_at(TAB_STRIP_PAD + 2.0 * (TAB_W + TAB_GAP) + 120.0, 3), 3);
        assert_eq!(tab_slot_at(5000.0, 3), 3, "past the last tab is after it");
        assert!(on_tab_strip([200.0, 10.0], 800.0));
        assert!(on_tab_strip([200.0, TAB_H + TAB_TEAR - 1.0], 800.0));
        assert!(!on_tab_strip([200.0, TAB_H + TAB_TEAR + 1.0], 800.0), "pulled down off the strip");
        assert!(!on_tab_strip([-TAB_TEAR - 1.0, 10.0], 800.0), "pulled out past the window's side");
    }

    #[test]
    fn opened_folders_become_tabs_of_the_running_window() {
        let a = scratch("open-a");
        let b = scratch("open-b");
        let s = with_folders(&[&a, &b]);
        assert_eq!(s.tabs.len(), 3, "the launch's own tab plus one per folder");
        assert_eq!(s.active_tab, 2, "the last folder opened shows");
        assert_eq!(s.root, b);
        assert_eq!(s.tabs[1].root, a);
    }

    #[test]
    fn reordering_keeps_the_showing_tab_showing() {
        let (a, b) = (scratch("order-a"), scratch("order-b"));
        let mut s = with_folders(&[&a, &b]);
        let before = names(&s);
        // The showing tab (the last) moves to the front.
        move_tab(&mut s, 2, 0);
        assert_eq!(names(&s), vec![before[2].clone(), before[0].clone(), before[1].clone()]);
        assert_eq!(s.active_tab, 0);
        assert_eq!(s.root, b, "the window still shows the tab that moved");
        // Another tab moved past the showing one shifts it along.
        move_tab(&mut s, 2, 0);
        assert_eq!(s.active_tab, 1);
        assert_eq!(s.root, b);
        // Let go where it was taken: nothing moves.
        move_tab(&mut s, 1, 1);
        move_tab(&mut s, 1, 2);
        assert_eq!(s.active_tab, 1);
    }

    #[test]
    fn a_tab_moved_to_another_window_keeps_its_place_and_history() {
        let (a, b) = (scratch("move-a"), scratch("move-b"));
        let mut from = with_folders(&[&a]);
        go(&mut from, b.clone());
        from.selected = Vec::new();
        assert_eq!(from.history.last().map(|spot| spot.root.clone()), Some(a.clone()));
        let mut to = init();
        to.window_key = "lyre-test-target".into();
        // The showing tab leaves; the window shows the tab beside it.
        let tab = detach_tab(&mut from, 1);
        assert_eq!(from.tabs.len(), 1);
        assert_ne!(from.root, b);
        assert_eq!(tab.root, b);
        // The other window takes it at the front and shows it, history and all.
        multiwin::register("lyre-test-target", rune::App::new(app_spec()).handle());
        assert!(multiwin::hand_tab("lyre-test-target", tab, 0));
        receive_tabs(&mut to);
        multiwin::closed("lyre-test-target");
        assert_eq!(to.tabs.len(), 2);
        assert_eq!(to.active_tab, 0);
        assert_eq!(to.root, b);
        assert_eq!(to.history.last().map(|spot| spot.root.clone()), Some(a.clone()));
        assert!(go_back(&mut to), "the moved tab can still go back");
        assert_eq!(to.root, a);
    }

    #[test]
    fn a_torn_out_tab_opens_as_its_own_window_state() {
        let a = scratch("torn");
        std::fs::write(a.join("note.txt"), "x").unwrap();
        let mut from = with_folders(&[&a]);
        from.entries = scan(&a).0;
        refresh_visible(&mut from);
        let tab = capture_tab(&from);
        let s = init_with(Some(tab));
        assert_eq!(s.tabs.len(), 1);
        assert_eq!(s.root, a);
        assert_eq!(s.entries.len(), 1, "the listing comes with the tab");
        assert!(s.startup_check_done, "only the launch's window offers updates");
        assert!(s.launch_folder.is_none());
    }

    #[test]
    fn the_launchs_own_folder_handed_back_does_not_open_twice() {
        let (a, b) = (scratch("launch-a"), scratch("launch-b"));
        let mut s = init();
        s.launch_folder = Some(a.clone());
        let mut rt = rune::Runtime::new(init(), view, (800.0, 600.0), rune::Env::new(true, 1.0));
        rt.update(|_, tx| {
            files_opened(&mut s, std::slice::from_ref(&a), tx);
            assert_eq!(s.tabs.len(), 1, "the folder the window opened with is not a new tab");
            std::fs::write(b.join("note.txt"), "x").unwrap();
            files_opened(&mut s, &[a.clone(), b.join("note.txt")], tx);
        });
        assert_eq!(s.tabs.len(), 3, "later it is, and a file opens its folder");
        assert_eq!(s.root, b);
    }

    fn rect_of(rt: &rune::Runtime<App>, key: &str) -> [f32; 4] {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("no element keyed {key}"))
            .rect
    }

    /// A tab dragged along the strip and let go past the last one moves there
    /// and is the one showing: the release that ends the drag must not also
    /// count as a press on whatever tab now sits where the drag began.
    #[test]
    fn a_tab_dragged_along_the_strip_moves_and_shows() {
        let (a, b) = (scratch("strip-a"), scratch("strip-b"));
        let mut rt = rune::Runtime::new(with_folders(&[&a, &b]), view, (1000.0, 600.0), rune::Env::new(true, 1.0));
        rt.update(|s, _tx| {
            s.rect_window.set([0.0, 0.0, 1000.0, 600.0]);
            switch_tab(s, 0);
        });
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        let first = rt.state.tabs[0].root.clone();
        let tab = rect_of(&rt, "tab-0");
        let (x, y) = (tab[0] + 40.0, tab[1] + tab[3] * 0.5);
        let end = TAB_STRIP_PAD + 3.0 * (TAB_W + TAB_GAP) - 20.0;
        rt.pointer_down(x, y);
        rt.pointer_move(x + 30.0, y);
        rt.pointer_move(end, y + 2.0);
        rt.frame(1.0 / 60.0);
        assert!(rt.state.tab_drag.as_ref().is_some_and(|d| d.moved && !d.torn), "the tab is held along the strip");
        rt.pointer_up(end, y + 2.0);
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);
        assert!(rt.state.tab_drag.is_none());
        assert_eq!(rt.state.tabs.len(), 3);
        assert_eq!(rt.state.active_tab, 2, "the moved tab is last, and still showing");
        assert_eq!(rt.state.root, first);
    }

    #[test]
    fn settings_another_window_saved_keep_this_windows_size() {
        let mut s = init();
        s.window_settled = (1234, 567);
        let favorites = s.favorites.clone();
        reload_prefs(&mut s);
        assert_eq!(s.window_settled, (1234, 567));
        assert_eq!(s.favorites, favorites);
        assert_eq!(s.prefs_sig, prefs_signature(&s), "nothing reads as changed, so nothing is written back");
    }
}

#[cfg(test)]
mod history_tests {
    use super::*;

    /// Creating or deleting where the account has no permission must say so and
    /// leave the window as it was: the reported symptom was the application
    /// closing instead.
    #[cfg(windows)]
    mod permissions {
        use super::*;

        /// A folder that can be read and listed but not written to: Everyone is
        /// denied write-data and add-file, which is what C:\Projects is for an
        /// account without it.
        fn read_only(tag: &str) -> Option<PathBuf> {
            let dir = std::env::temp_dir().join(format!("lyre-perm-{tag}-{}", std::process::id()));
            let _ = deny(&dir, false);
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).ok()?;
            deny(&dir, true)?.then_some(dir)
        }

        /// Grant or remove the deny entry; false when this account cannot.
        fn deny(dir: &Path, on: bool) -> Option<bool> {
            let mut command = std::process::Command::new("icacls");
            command.arg(dir);
            if on {
                command.arg("/deny").arg("*S-1-1-0:(WD,AD)");
            } else {
                command.arg("/remove:d").arg("*S-1-1-0");
            }
            command.output().ok().map(|out| out.status.success())
        }

        fn clean(dir: &Path) {
            deny(dir, false);
            let _ = std::fs::remove_dir_all(dir);
        }

        fn open_in(dir: &Path) -> App {
            let mut s = init();
            s.view = View::Files;
            s.root = dir.to_path_buf();
            s.crumbs = vec![dir.file_name().unwrap_or_default().to_string_lossy().into_owned()];
            s
        }

        #[test]
        fn creating_a_folder_where_you_may_not_says_so() {
            let Some(dir) = read_only("create") else { return };
            let mut s = open_in(&dir);
            begin_new_folder(&mut s);
            if let Some(Dialog::NewFolder { edit, .. }) = s.dialog.as_mut() {
                edit.text = "new folder".into();
            }
            commit_new_folder(&mut s);
            assert!(s.dialog.is_none(), "the dialog closes either way");
            assert!(
                s.notice.contains("Could not create the folder"),
                "the window must say why, got {:?}",
                s.notice
            );
            assert!(same_path(&s.root, &dir), "and stay in the folder it was in");
            clean(&dir);
        }

        #[test]
        fn deleting_a_file_that_cannot_be_deleted_says_so() {
            // A plain writable folder, so the file can be made first; the deny
            // entry then goes on the file, which is what a protected item has.
            let dir = std::env::temp_dir().join(format!("lyre-perm-delete-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let file = dir.join("kept.txt");
            std::fs::write(&file, b"x").unwrap();
            // Windows lets a file be deleted through its folder's delete-child
            // right, so both the file and the folder have to refuse it.
            let denied = std::process::Command::new("icacls")
                .arg(&file)
                .args(["/deny", "*S-1-1-0:(D)"])
                .output()
                .is_ok_and(|out| out.status.success())
                && std::process::Command::new("icacls")
                    .arg(&dir)
                    .args(["/deny", "*S-1-1-0:(DC)"])
                    .output()
                    .is_ok_and(|out| out.status.success());
            if !denied {
                clean(&dir);
                return;
            }

            let mut s = open_in(&dir);
            start_delete(&mut s, fileops::DeleteMode::Permanent, vec![file.clone()]);
            for _ in 0..250 {
                drain_op(&mut s);
                if s.transfer.is_none() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            assert!(s.transfer.is_none(), "the operation ends rather than hanging");
            assert!(file.exists(), "the file it could not delete is still there");
            assert!(
                s.notice.contains("os error 5") || s.notice.contains("Access is denied"),
                "the window must say why it could not delete, got {:?}",
                s.notice
            );
            let _ = std::process::Command::new("icacls")
                .arg(&file)
                .args(["/remove:d", "*S-1-1-0"])
                .output();
            let _ = std::process::Command::new("icacls")
                .arg(&dir)
                .args(["/remove:d", "*S-1-1-0"])
                .output();
            clean(&dir);
        }
    }

    /// A folder on disk that is not one of the rail's places.
    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lyre-history-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The reported bug: This PC, then a folder, then Back did not return to
    /// This PC. History kept bare paths, and This PC has none of its own: it
    /// stood on the last real folder, that folder was what got recorded, and
    /// Back walked out of the page instead of going back to it.
    #[test]
    fn back_from_a_folder_returns_to_this_pc() {
        let mut s = init();
        navigate(&mut s, 9);
        assert!(s.view == View::ThisPc, "the rail press opened This PC");
        let folder = scratch("thispc");
        go(&mut s, folder.clone());
        assert!(s.view == View::Files, "the folder opened");
        go_back(&mut s);
        assert!(
            s.view == View::ThisPc,
            "Back must return to This PC, not to the folder This PC was opened from"
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// The same for the landing page, which has no path either.
    #[test]
    fn back_returns_to_quick_access() {
        let mut s = init();
        let folder = scratch("quick");
        go(&mut s, folder.clone());
        navigate(&mut s, 2);
        assert!(s.view == View::QuickAccess, "the rail press opened Quick Access");
        let inner = folder.join("inner");
        std::fs::create_dir_all(&inner).unwrap();
        go(&mut s, inner);
        go_back(&mut s);
        assert!(s.view == View::QuickAccess, "Back must return to Quick Access");
        go_back(&mut s);
        assert!(s.view == View::Files, "and once more to the folder before it");
        assert!(same_path(&s.root, &folder), "which is the folder it was");
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// Forward walks the same steps the other way.
    #[test]
    fn forward_returns_to_the_folder_back_left() {
        let mut s = init();
        let first = scratch("fwd-a");
        let second = scratch("fwd-b");
        go(&mut s, first.clone());
        go(&mut s, second.clone());
        go_back(&mut s);
        assert!(same_path(&s.root, &first), "Back returned to the first folder");
        go_forward(&mut s);
        assert!(same_path(&s.root, &second), "Forward returned to the second");
        let _ = std::fs::remove_dir_all(&first);
        let _ = std::fs::remove_dir_all(&second);
    }

    /// Forward has to come back to a page too, not only to a folder.
    #[test]
    fn forward_returns_to_this_pc() {
        let mut s = init();
        navigate(&mut s, 9);
        let folder = scratch("fwd-pc");
        go(&mut s, folder.clone());
        go_back(&mut s);
        assert!(s.view == View::ThisPc);
        go_forward(&mut s);
        assert!(
            s.view == View::Files && same_path(&s.root, &folder),
            "Forward must return to the folder Back left"
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// Pressing the page already on screen is not a step: two presses of This PC
    /// must not need two presses of Back to leave it.
    #[test]
    fn pressing_the_page_you_are_on_does_not_stack_a_step() {
        let mut s = init();
        navigate(&mut s, 9);
        let depth = s.history.len();
        navigate(&mut s, 9);
        assert_eq!(s.history.len(), depth, "a re-press is not another step");
    }

    /// A window closed over a page and opened again on it still has its steps.
    #[test]
    fn the_gallery_keeps_its_place_in_history() {
        if gallery_folder().is_none() {
            // A machine without Pictures has no Gallery to enter.
            return;
        }
        let mut s = init();
        let folder = scratch("gallery");
        go(&mut s, folder.clone());
        navigate(&mut s, 1);
        assert!(s.view == View::Gallery, "the rail press opened the Gallery");
        let inner = folder.join("inner");
        std::fs::create_dir_all(&inner).unwrap();
        go(&mut s, inner);
        go_back(&mut s);
        assert!(s.view == View::Gallery, "Back must return to the Gallery");
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// Each tab carries its own steps, pages included: a tab sitting on This PC
    /// behind a folder still steps back to This PC after another tab is used.
    #[test]
    fn a_tab_keeps_its_own_steps_back_to_a_page() {
        let mut s = init();
        navigate(&mut s, 9);
        let folder = scratch("tabs");
        go(&mut s, folder.clone());
        // A second tab on Quick Access, then back to the first.
        new_tab(&mut s);
        switch_tab(&mut s, 0);
        assert!(
            s.view == View::Files && same_path(&s.root, &folder),
            "the first tab came back where it was"
        );
        go_back(&mut s);
        assert!(
            s.view == View::ThisPc,
            "the tab's own step back is the page it was on"
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// A step back over a folder that has since gone says so and stays put,
    /// rather than drawing a folder that is not there.
    #[test]
    fn back_to_a_folder_that_is_gone_says_so() {
        let mut s = init();
        let folder = scratch("gone");
        let elsewhere = std::env::temp_dir();
        go(&mut s, folder.clone());
        go(&mut s, elsewhere.clone());
        std::fs::remove_dir_all(&folder).unwrap();
        go_back(&mut s);
        assert!(
            s.notice.contains("is not available here"),
            "the window should say the folder is gone, got {:?}",
            s.notice
        );
        assert!(
            same_path(&s.root, &elsewhere),
            "and stay where it is instead of showing nothing"
        );
    }
}

#[cfg(test)]
mod link_tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lyre-link-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A real directory junction, which is what a folder "shortcut" on a
    /// Windows machine usually is. `cmd` makes one without needing privilege.
    #[cfg(windows)]
    fn junction(link: &Path, target: &Path) -> bool {
        std::process::Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(link)
            .arg(target)
            .output()
            .is_ok_and(|out| out.status.success())
    }

    /// The reported bug. `Documents\My Videos` is a directory junction, and the
    /// standard library reports `is_dir()` false for one because it treats a
    /// reparse point as a link. It was listed as a file: sorted with the files,
    /// drew a file's blank icon, and was handed to the shell, which opened the
    /// folder it names by starting a second Lyre window.
    #[cfg(windows)]
    #[test]
    fn a_directory_junction_is_a_folder_in_the_listing() {
        let base = scratch("junction");
        std::fs::create_dir_all(base.join("target")).unwrap();
        std::fs::create_dir_all(base.join("shown")).unwrap();
        let link = base.join("shown").join("My Videos");
        if !junction(&link, &base.join("target")) {
            // A machine that refuses junctions can say nothing about them.
            let _ = std::fs::remove_dir_all(&base);
            return;
        }
        let (entries, _) = scan(&base.join("shown"));
        let entry = entries.iter().find(|e| e.name == "My Videos").expect("listed");
        assert!(entry.is_dir, "a junction to a folder is a folder");
        assert_eq!(entry.type_label, "File folder");
        assert_eq!(
            icon_key(entry),
            "folder",
            "it draws the folder's icon, not a blank file's"
        );

        // The target goes. Explorer still lists the folder, and opening it says
        // the location is not available rather than showing an empty folder.
        std::fs::remove_dir_all(base.join("target")).unwrap();
        let (entries, _) = scan(&base.join("shown"));
        let entry = entries.iter().find(|e| e.name == "My Videos").expect("listed");
        assert!(entry.is_dir, "the link is still the folder it was");
        let mut s = init();
        let root = s.root.clone();
        go(&mut s, PathBuf::from(&entry.path));
        assert!(
            same_path(&s.root, &root),
            "a folder that leads nowhere is not opened"
        );
        assert!(
            s.notice.contains("not available here"),
            "and it says why: {}",
            s.notice
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Windows marks the legacy `Documents\My Videos` links with a deny on
    /// reading through them, so the link can be listed but never read. Only the
    /// folder it names can be shown, and that is what pressing one opens.
    #[cfg(windows)]
    #[test]
    fn a_link_that_cannot_be_listed_opens_the_folder_it_names() {
        let base = scratch("deny");
        std::fs::create_dir_all(base.join("Videos")).unwrap();
        std::fs::write(base.join("Videos").join("clip.mp4"), b"x").unwrap();
        std::fs::create_dir_all(base.join("shown")).unwrap();
        let link = base.join("shown").join("My Videos");
        if !junction(&link, &base.join("Videos")) {
            let _ = std::fs::remove_dir_all(&base);
            return;
        }
        // The deny Windows puts on them, by SID so it reads the same in every
        // language: everyone may not read the folder's contents.
        let denied = std::process::Command::new("icacls")
            .arg(&link)
            .arg("/deny")
            .arg("*S-1-1-0:(RD)")
            .output()
            .is_ok_and(|out| out.status.success());
        if !denied || fs::read_dir(&link).is_ok() {
            // A machine that will not take the deny cannot show this case.
            let _ = std::fs::remove_dir_all(&base);
            return;
        }
        let mut s = init();
        go(&mut s, link);
        assert!(
            same_path(&s.root, &base.join("Videos")),
            "the folder the link names is what opens"
        );
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        while s.scan_rx.is_some() && Instant::now() < deadline {
            drain_scan(&mut s);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(
            s.entries.iter().any(|e| e.name == "clip.mp4"),
            "and it is read, not shown as an empty folder"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Away from Windows a link carries no directory bit, so where it points is
    /// what decides — and a link to nothing is not a folder.
    #[cfg(unix)]
    #[test]
    fn a_symlink_is_a_folder_when_it_points_at_one() {
        use std::os::unix::fs::symlink;
        let base = scratch("symlink");
        std::fs::create_dir_all(base.join("dir")).unwrap();
        symlink(base.join("dir"), base.join("link")).unwrap();
        let (entries, _) = scan(&base);
        assert!(
            entries.iter().find(|e| e.name == "link").expect("listed").is_dir,
            "a link to a folder is a folder"
        );
        std::fs::remove_dir_all(base.join("dir")).unwrap();
        let (entries, _) = scan(&base);
        assert!(
            !entries.iter().find(|e| e.name == "link").expect("listed").is_dir,
            "a link to nothing is not a folder"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// The same reported bug for a real shortcut: a `.lnk` to a folder was handed
    /// to the shell, which asked Lyre to open the folder and started a second
    /// window on it. The folder opens in this window instead.
    #[test]
    fn a_shortcut_to_a_folder_opens_in_this_window() {
        let base = scratch("lnk");
        std::fs::create_dir_all(base.join("Videos")).unwrap();
        let shortcut_path = base.join("My Videos.lnk");
        std::fs::write(
            &shortcut_path,
            shortcut::encoded(&base.join("Videos").to_string_lossy(), ""),
        )
        .unwrap();
        let mut s = init();
        open_path(&mut s, &shortcut_path.to_string_lossy(), false);
        assert!(matches!(s.view, View::Files), "the folder opens here");
        assert!(
            same_path(&s.root, &base.join("Videos")),
            "and shows the folder the shortcut names"
        );
        assert_eq!(s.tab, "Videos");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A shortcut to a file stays the shell's: it is what runs an application
    /// with its arguments, its working directory and its window state.
    #[test]
    fn a_shortcut_to_a_file_is_left_to_the_shell() {
        let base = scratch("lnk-file");
        std::fs::write(base.join("notes.txt"), b"x").unwrap();
        let shortcut_path = base.join("notes.lnk");
        std::fs::write(
            &shortcut_path,
            shortcut::encoded(&base.join("notes.txt").to_string_lossy(), ""),
        )
        .unwrap();
        assert_eq!(
            shortcut::folder_target(&shortcut_path.to_string_lossy()),
            None,
            "a file's shortcut names no folder to open here"
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}

#[cfg(test)]
mod move_tests {
    use super::*;

    fn move_scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lyre-move-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A project folder with something in it, so an emptied folder shows.
    fn move_project(root: &Path, name: &str) {
        let dir = root.join(name);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("index.html"), b"<h1>hi</h1>").unwrap();
        std::fs::write(dir.join("src").join("app.js"), b"main()").unwrap();
    }

    fn move_open(root: &Path) -> App {
        let mut s = init();
        s.view = View::Files;
        s.root = root.to_path_buf();
        s.undo.clear();
        s.redo.clear();
        s.entries = scan(root).0;
        refresh_visible(&mut s);
        s
    }

    fn move_paths(root: &Path, names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(|name| root.join(name)).collect()
    }

    fn move_wait(s: &mut App) {
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        loop {
            drain_op(s);
            if s.transfer.is_none() {
                return;
            }
            assert!(Instant::now() < deadline, "the operation did not finish");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// Let go of a drag over a folder, the way the window does it.
    fn drop_onto(s: &mut App, sources: &[PathBuf], target: PathBuf, mode: fileops::Mode) {
        s.drag = Some(DragState {
            paths: sources.iter().map(|p| p.to_string_lossy().into_owned()).collect(),
            at: (0.0, 0.0),
            shift: false,
            target: Some(DropTarget::Folder(target)),
            target_key: String::new(),
            mode,
        });
        finish_drag(s);
    }

    fn names_in(dir: &Path) -> Vec<String> {
        let mut out: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|item| item.file_name().to_string_lossy().into_owned())
            .collect();
        out.sort();
        out
    }

    /// The reported bug: two projects dragged into a folder made for them.
    #[test]
    fn two_projects_move_into_the_folder_made_for_them() {
        let root = move_scratch("two");
        move_project(&root, "Presenter");
        move_project(&root, "presenter-pwa");
        let mut s = move_open(&root);
        let mut edit = TextEdit::default();
        edit.text = "ChurchApp".into();
        s.dialog = Some(Dialog::NewFolder { parent: root.clone(), edit });
        commit_new_folder(&mut s);
        assert!(root.join("ChurchApp").is_dir(), "the folder was made");
        let sources = move_paths(&root, &["Presenter", "presenter-pwa"]);
        drop_onto(&mut s, &sources, root.join("ChurchApp"), fileops::Mode::Cut);
        move_wait(&mut s);
        assert_eq!(names_in(&root), vec!["ChurchApp".to_string()], "only the folder is left");
        assert_eq!(
            names_in(&root.join("ChurchApp")),
            vec!["Presenter".to_string(), "presenter-pwa".to_string()],
            "both projects are in it"
        );
        assert!(root.join("ChurchApp").join("Presenter").join("index.html").exists());
        assert!(root.join("ChurchApp").join("presenter-pwa").join("src").join("app.js").exists());

        // Ctrl+Z puts both back where they came from, and only then takes the
        // folder away: the move is what the last press has to take back.
        undo_last(&mut s);
        assert_eq!(
            names_in(&root),
            vec!["ChurchApp".to_string(), "Presenter".to_string(), "presenter-pwa".to_string()],
            "undo moved both projects back: {}",
            s.notice
        );
        assert!(root.join("Presenter").join("index.html").exists());
        undo_last(&mut s);
        assert!(!root.join("ChurchApp").exists(), "a second press takes the empty folder away");

        // Ctrl+Y twice does the folder and the move again.
        redo_last(&mut s);
        assert!(root.join("ChurchApp").is_dir(), "redo made the folder again");
        redo_last(&mut s);
        assert!(
            root.join("ChurchApp").join("Presenter").join("index.html").exists(),
            "and redo moved the projects in again: {}",
            s.notice
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A selection that names the destination itself is refused before anything
    /// moves, so there is no half-done move to explain.
    #[test]
    fn a_drop_that_names_its_own_destination_moves_nothing() {
        let root = move_scratch("own");
        move_project(&root, "Presenter");
        move_project(&root, "presenter-pwa");
        let mut s = move_open(&root);
        let mut edit = TextEdit::default();
        edit.text = "ChurchApp".into();
        s.dialog = Some(Dialog::NewFolder { parent: root.clone(), edit });
        commit_new_folder(&mut s);
        assert!(root.join("ChurchApp").is_dir(), "the folder was made");
        // Picked along with the folder itself.
        let sources = move_paths(&root, &["Presenter", "ChurchApp"]);
        drop_onto(&mut s, &sources, root.join("ChurchApp"), fileops::Mode::Cut);
        move_wait(&mut s);
        assert!(
            root.join("Presenter").join("index.html").exists(),
            "the project stayed where it was: {}",
            s.notice
        );
        assert_eq!(
            names_in(&root.join("ChurchApp")),
            Vec::<String>::new(),
            "nothing landed in the folder"
        );

        // Ctrl+Z has only the folder to take back, and the projects are safe.
        undo_last(&mut s);
        assert!(!root.join("ChurchApp").exists(), "the folder is gone: {}", s.notice);
        assert!(root.join("Presenter").join("index.html").exists(), "and the project is untouched");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A move that stops half way still moved things, so Ctrl+Z must put those
    /// back. It used to leave no record and then delete the folder the items
    /// had just landed in, which took them with it.
    #[test]
    fn undo_after_a_move_that_stopped_half_way_puts_it_back() {
        let root = move_scratch("halfway");
        move_project(&root, "Presenter");
        move_project(&root, "presenter-pwa");
        let mut s = move_open(&root);
        let mut edit = TextEdit::default();
        edit.text = "ChurchApp".into();
        s.dialog = Some(Dialog::NewFolder { parent: root.clone(), edit });
        commit_new_folder(&mut s);
        // The last item cannot go, as a locked file or a vanished path would
        // decide, so the paste lands two and stops.
        let mut sources = move_paths(&root, &["Presenter", "presenter-pwa"]);
        sources.push(root.join("Ghost"));
        drop_onto(&mut s, &sources, root.join("ChurchApp"), fileops::Mode::Cut);
        move_wait(&mut s);
        assert!(
            root.join("ChurchApp").join("Presenter").join("index.html").exists(),
            "the projects that did move are there: {}",
            s.notice
        );
        assert!(root.join("ChurchApp").join("presenter-pwa").join("index.html").exists());
        assert!(s.notice.contains("then stopped"), "the stop is said: {}", s.notice);

        undo_last(&mut s);
        assert!(
            root.join("Presenter").join("index.html").exists(),
            "undo put the moved project back: {}",
            s.notice
        );
        assert!(root.join("presenter-pwa").join("index.html").exists(), "and the other too");
        assert!(root.join("ChurchApp").is_dir(), "the folder itself is left alone");
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod bugfix_tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lyre-bugfix-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_test_entry(name: &str, path: &str, is_dir: bool, modified_at: Option<i64>) -> Entry {
        let kind = classify(name, is_dir);
        Entry {
            name: name.to_string(),
            path: path.to_string(),
            is_dir,
            size: if is_dir { 0 } else { 10 },
            modified: modified_at.map(format_time).unwrap_or_default(),
            modified_at,
            type_label: kind_label(kind).to_string(),
            kind,
            hidden: false,
            system: false,
            fixture: false,
            fixture_size: String::new(),
        }
    }

    #[test]
    fn list_view_tile_and_search_drop_targets_resolve_to_entries() {
        let base = scratch("drop-list");
        let zdir = base.join("zdir");
        let fav = scratch("drop-list-fav");
        std::fs::create_dir_all(&zdir).unwrap();
        let mut s = init();
        s.view = View::Files;
        s.root = base.clone();
        s.entries = scan(&base).0;
        refresh_visible(&mut s);
        s.favorites = vec![fav.to_string_lossy().into_owned()];

        // List, Grid, and Tiles item keys must resolve to the displayed entry,
        // never to s.favorites[0].
        for key_path in ["main/list-items/litem-0", "main/tiles/tile-0", "main/tiles-view/tileitem-0"] {
            let (key, target) = parse_drop_target(&s, key_path);
            assert!(key.starts_with("row:"), "{key_path} -> {key}");
            assert_eq!(target, Some(DropTarget::Folder(zdir.clone())));
        }
        // Quick Access favorites still resolve on list-0.
        assert_eq!(
            parse_drop_target(&s, "main/home/list-0").1,
            Some(DropTarget::Folder(fav.clone()))
        );

        // Search mode must scan s.search_hits rather than s.entries.
        let hit_dir = base.join("only_in_search");
        s.searching = true;
        s.search_hits = vec![search::Hit {
            entry: make_test_entry("only_in_search", &hit_dir.to_string_lossy(), true, None),
            score: 100,
            indices: vec![],
        }];
        let (_, target) = parse_drop_target(&s, "main/list-items/litem-0");
        assert_eq!(target, Some(DropTarget::Folder(hit_dir.clone())));
        let row_path = format!("window/list-area/viewport/rows/{}/#0", hit_dir.to_string_lossy());
        assert_eq!(parse_drop_target(&s, &row_path).1, Some(DropTarget::Folder(hit_dir)));
        let _ = std::fs::remove_dir_all(&base);
        let _ = std::fs::remove_dir_all(&fav);
    }

    #[test]
    fn tab_drop_target_uses_live_state_and_rejects_non_files_tabs() {
        let base = scratch("tab-drop");
        let mut s = init();
        load(&mut s, Fixture::QuickAccess);
        s.tabs = vec![capture_tab(&s)];
        s.active_tab = 0;
        // Quick Access tab must reject drops even if a stale root was behind it,
        // while middle-click tab_index_from_path can still close it.
        assert_eq!(parse_drop_target(&s, "main/tabs/tab-0").1, None);
        assert_eq!(drop_target_path(&s, Some(&DropTarget::Tab(0))), None);
        assert_eq!(tab_index_from_path(&s, "main/tabs/tab-0"), Some(0));

        // Navigating active tab 0 to a real folder updates live drop resolution
        // even before tabs[0] is recaptured.
        s.view = View::Files;
        s.root = base.clone();
        assert_eq!(parse_drop_target(&s, "main/tabs/tab-0").1, Some(DropTarget::Tab(0)));
        assert_eq!(drop_target_path(&s, Some(&DropTarget::Tab(0))), Some(base.clone()));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(windows)]
    #[test]
    fn volume_of_is_case_insensitive_on_windows() {
        let mut s = init();
        s.volumes = vec![volumes::Volume {
            path: PathBuf::from("C:\\"),
            label: String::new(),
            kind: volumes::VolumeKind::Fixed,
            free: 0,
            total: 0,
        }];
        assert_eq!(
            volume_of(&s, Path::new("c:\\Users\\test.txt")),
            volume_of(&s, Path::new("C:\\Other\\dest.txt"))
        );
    }

    #[test]
    fn redo_copied_partial_failure_does_not_put_failed_items_on_undo() {
        let base = scratch("redo-copied");
        let src = base.join("src");
        let dst = base.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let a_src = src.join("a.txt");
        let b_src = src.join("b.txt");
        let a_dst = dst.join("a.txt");
        let b_dst = dst.join("b.txt");
        std::fs::write(&a_src, b"aaa").unwrap();
        std::fs::write(&b_src, b"bbb").unwrap();

        let mut s = init();
        s.view = View::Files;
        s.root = dst.clone();
        record_undo(
            &mut s,
            Undo::Copied {
                pairs: vec![(a_src.clone(), a_dst.clone()), (b_src.clone(), b_dst.clone())],
                replaced: Vec::new(),
            },
        );
        std::fs::copy(&a_src, &a_dst).unwrap();
        std::fs::copy(&b_src, &b_dst).unwrap();

        undo_last(&mut s);
        assert!(!a_dst.exists() && !b_dst.exists());

        // An unrelated file takes b_dst before Redo.
        std::fs::write(&b_dst, b"preexisting").unwrap();
        redo_last(&mut s);
        assert!(a_dst.exists(), "a.txt was copied again");
        assert_eq!(std::fs::read_to_string(&b_dst).unwrap(), "preexisting");
        assert!(!s.redo.is_empty(), "failed b.txt remains on redo");

        // Pressing Undo must remove only a_dst and NEVER delete preexisting b_dst!
        undo_last(&mut s);
        assert!(!a_dst.exists(), "a_dst was undone");
        assert_eq!(
            std::fs::read_to_string(&b_dst).unwrap(),
            "preexisting",
            "preexisting file at failed redo destination must not be deleted"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn redo_copied_with_failed_replace_keeps_failed_replace_out_of_went() {
        let base = scratch("redo-replace-fail");
        let r = fileops::Replaced {
            source: base.join("src.txt"),
            target: base.join("target.txt"),
            old: base.join("old.bak"),
            new: PathBuf::new(), // missing backup causes swap_forward to fail
        };
        std::fs::write(&r.target, b"restored").unwrap();
        let action = Undo::Copied { pairs: vec![(r.source.clone(), r.target.clone())], replaced: vec![r] };
        let stepped = put_back(&action);
        assert!(stepped.went.is_none(), "failed replace must not enter undo");
        assert!(stepped.left.is_some(), "failed replace stays in redo");
        assert!(stepped.error.is_some());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn redo_trashed_partial_failure_keeps_remaining_items() {
        let base = scratch("redo-trash-partial");
        let a = base.join("a.txt");
        let missing = base.join("missing.txt");
        std::fs::write(&a, b"hi").unwrap();
        let now = std::time::SystemTime::now();
        let trashed_rec = |p: PathBuf| fileops::Trashed {
            original: p,
            when: now,
            #[cfg(unix)]
            trashed: None,
            #[cfg(unix)]
            info: None,
        };
        let action = Undo::Trashed {
            items: vec![trashed_rec(a.clone()), trashed_rec(missing.clone())],
        };
        let stepped = put_back(&action);
        assert!(stepped.error.is_some());
        if let Some(Undo::Trashed { items }) = stepped.went {
            assert_eq!(items.len(), 1);
            assert!(stepped.left.is_some(), "remaining failed item must be kept in left");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn same_folder_cut_paste_is_noop_and_paste_conflict_cancel_cleans_staged() {
        let base = scratch("same-folder");
        let sub = base.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let file = base.join("a.txt");
        std::fs::write(&file, b"x").unwrap();
        let stage_src = base.join("staged.txt");
        std::fs::write(&stage_src, b"s").unwrap();
        let staged = osdrag::stage(std::slice::from_ref(&stage_src))[0].clone();
        assert!(staged.exists());

        let mut s = init();
        s.view = View::Files;
        s.root = base.clone();
        // Relative .. path refers to the same folder as base.
        paste_into(&mut s, vec![file.clone()], fileops::Mode::Cut, sub.join(".."));
        assert!(s.transfer.is_none());
        assert_eq!(s.notice, "Those items are already in this folder");

        // Cancelling PasteConflict cleans s.drop_staged.
        s.drop_staged = vec![staged.clone()];
        open_dialog(
            &mut s,
            Dialog::PasteConflict {
                mode: fileops::Mode::Copy,
                sources: vec![staged.clone()],
                target: base.clone(),
            },
        );
        press_dialog_button(&mut s, DialogButton::Cancel);
        assert!(s.dialog.is_none());
        assert!(s.drop_staged.is_empty());
        assert!(!staged.exists());

        // Broken symlink at destination must be detected as a conflict.
        let src_dir = base.join("src");
        std::fs::create_dir_all(&src_dir).unwrap();
        let src_file = src_dir.join("broken.txt");
        std::fs::write(&src_file, b"real").unwrap();
        let dst_link = base.join("broken.txt");
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(base.join("nonexistent"), &dst_link).is_ok();
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(base.join("nonexistent"), &dst_link).is_ok();
        if linked {
            paste_into(&mut s, vec![src_file], fileops::Mode::Copy, base.clone());
            assert!(matches!(s.dialog, Some(Dialog::PasteConflict { .. })));
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn drain_op_cut_partial_failure_keeps_unmoved_clipboard_items() {
        let mut s = init();
        let a = PathBuf::from("/fake/a.txt");
        let b = PathBuf::from("/fake/b.txt");
        s.clipboard = Some((vec![a.clone(), b.clone()], fileops::Mode::Cut));
        s.op_cut_paths = Some(vec![a.clone(), b.clone()]);
        let mut t = Transfer::new("Moving", 2);
        t.done = 1;
        s.transfer = Some(t);
        let (tx, rx) = std::sync::mpsc::channel();
        s.op_rx = Some(rx);
        tx.send(OpMsg::Done {
            outcome: Err("Moved 1 item, then stopped: fail".into()),
            undo: Some(Undo::Moved {
                pairs: vec![(a.clone(), PathBuf::from("/dest/a.txt"))],
                replaced: Vec::new(),
            }),
        })
        .unwrap();
        assert!(drain_op(&mut s));
        assert_eq!(s.clipboard, Some((vec![b], fileops::Mode::Cut)));
    }

    /// The reported freeze: Delete permanently in the bin ran on the window
    /// thread. It now runs as an operation, and what it said survives the bin
    /// reloading behind it.
    #[test]
    fn deleting_from_the_bin_runs_off_the_window_and_keeps_its_outcome() {
        let mut s = init();
        s.view = View::RecycleBin;
        let dir = std::env::temp_dir().join(format!("lyre-bin-dialog-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let item = fileops::BinItem {
            original: dir.join("gone.txt"),
            content: dir.join("content"),
            info: dir.join("record"),
            when: std::time::SystemTime::now(),
            size: 1,
            is_dir: false,
        };
        std::fs::write(&item.content, b"x").unwrap();
        std::fs::write(&item.info, b"x").unwrap();
        open_dialog(&mut s, Dialog::BinDelete { item: item.clone() });
        press_dialog_button(&mut s, DialogButton::Confirm);
        assert!(s.dialog.is_none());
        assert!(s.op_rx.is_some(), "the delete runs on a worker");
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        while s.op_rx.is_some() && Instant::now() < deadline {
            drain_op(&mut s);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(s.op_rx.is_none(), "the delete finished");
        assert!(!item.content.exists() && !item.info.exists());
        assert_eq!(s.notice, "Deleted 1 item");

        // The reload answering keeps the outcome on screen.
        let (tx, rx) = std::sync::mpsc::channel();
        s.bin_rx = Some(rx);
        tx.send(Vec::new()).unwrap();
        let mut rt = rune::Runtime::new(init(), view, (800.0, 600.0), rune::Env::new(true, 1.0));
        rt.update(|_, tx| {
            poll(&mut s, 0.0, tx);
        });
        assert_eq!(s.notice, "Deleted 1 item");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn virtual_views_gate_file_ops() {
        let mut s = init();
        s.entries = vec![make_test_entry("secret.txt", "/fake/secret.txt", false, None)];
        s.visible = vec![0];
        s.selected = vec![0];

        s.view = View::RecycleBin;
        begin_rename(&mut s);
        assert!(s.dialog.is_none());
        begin_delete(&mut s, false);
        assert!(s.dialog.is_none());
        cut_selection(&mut s);
        copy_selection(&mut s);
        assert!(s.clipboard.is_none());

        s.view = View::QuickAccess;
        s.quick_access_tab = 1; // Favorites tab hides Recent entries
        begin_rename(&mut s);
        assert!(s.dialog.is_none());
        begin_delete(&mut s, true);
        assert!(s.dialog.is_none());
        cut_selection(&mut s);
        copy_selection(&mut s);
        assert!(s.clipboard.is_none());
    }

    #[test]
    fn search_selection_clear_and_remap_and_context_target_and_rename_focus() {
        let base = scratch("sel-ctx");
        std::fs::write(base.join("alpha.txt"), b"a").unwrap();
        std::fs::write(base.join("beta.txt"), b"b").unwrap();

        let mut s = init();
        s.view = View::Files;
        s.root = base.clone();
        s.entries = scan(&base).0;
        refresh_visible(&mut s);
        select_entry(&mut s, 0);
        start_search(&mut s, "a".into());
        assert!(s.selected.is_empty(), "start_search must clear prior folder selection");

        // Simulate streamed hits, select "alpha.txt" at index 1 before Event::Done sorts it to 0.
        let (tx, rx) = std::sync::mpsc::channel();
        s.search_rx = Some(rx);
        s.search_hits = vec![
            search::Hit { entry: s.entries[1].clone(), score: 10, indices: vec![] },
            search::Hit { entry: s.entries[0].clone(), score: 100, indices: vec![] },
        ];
        select_entry(&mut s, 1);
        assert_eq!(s.search_hits[1].entry.name, "alpha.txt");
        tx.send(search::Event::Done { matched: 2, scanned: 2, elapsed_ms: 1, truncated: false })
            .unwrap();
        drain_search(&mut s);
        assert_eq!(s.selected, vec![0]);
        assert_eq!(s.search_hits[s.selected[0]].entry.name, "alpha.txt");

        // context_target_at must map display row 0 -> ei via ei_at_row.
        clear_search(&mut s);
        s.keep_order = false;
        s.sort = 0;
        s.sort_desc = true;
        refresh_visible(&mut s);
        assert_eq!(s.visible, vec![1, 0]);
        s.marquee_rects.replace(vec![[0.0, 100.0, 200.0, 130.0]]);
        assert_eq!(context_target_at(&s, 50.0, 110.0), (CtxScope::Item, 1));

        // Filter hides entry 0, leaving only entry 1 visible; begin_rename still works and selects stem.
        s.search_edit.text = "beta".into();
        refresh_visible(&mut s);
        assert_eq!(s.visible, vec![1]);
        select_entry(&mut s, 1);
        begin_rename(&mut s);
        match &s.dialog {
            Some(Dialog::Rename { edit, .. }) => {
                assert!(edit.focused);
                assert_eq!(edit.anchor, 0);
                assert_eq!(edit.focus, 4); // "beta"
            }
            _ => panic!("expected Rename dialog"),
        }
        s.dialog = None;
        begin_new_folder(&mut s);
        match &s.dialog {
            Some(Dialog::NewFolder { edit, .. }) => {
                assert!(edit.focused);
                assert_eq!(edit.anchor, 0);
                assert_eq!(edit.focus, "New folder".len());
            }
            _ => panic!("expected NewFolder dialog"),
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn name_match_ignores_case_and_reports_character_offsets() {
        assert_eq!(name_match("Résumé.PDF", "umé.p"), Some(3..8));
        assert_eq!(name_match("Notes", "NOTES"), None, "the needle arrives folded");
        assert_eq!(name_match("Notes", "otes"), Some(1..5));
        assert_eq!(name_match("Notes", ""), None);
        assert_eq!(name_match("ab", "abc"), None);
    }

    #[test]
    fn typing_in_a_folder_filters_it_and_escape_restores_it() {
        let key = |k: Key| KeyEvent { key: k, mods: Default::default() };
        let typed = |t: &str| key(Key::Text(t.into()));
        let mut s = init();
        s.view = View::Files;
        s.keep_order = false;
        s.groups.clear();
        s.entries = vec![
            make_test_entry("alpha.txt", "/x/alpha.txt", false, None),
            make_test_entry("Beta.md", "/x/Beta.md", false, None),
            make_test_entry("gamma", "/x/gamma", true, None),
        ];
        refresh_visible(&mut s);
        assert_eq!(s.visible.len(), 3);
        let mut rt = rune::Runtime::new(init(), view, (800.0, 600.0), rune::Env::new(true, 1.0));
        rt.update(|_, tx| {
            // A space with nothing typed toggles the focused row, as before.
            s.focused = Some(0);
            assert!(handle_key(&mut s, &typed(" "), tx));
            assert!(s.quick_filter.is_empty());
            assert_eq!(s.selected, vec![0]);

            // Letters narrow the list, any case, and select the first match.
            assert!(handle_key(&mut s, &typed("B"), tx));
            assert!(quick_filter_active(&s));
            assert_eq!(s.visible, vec![1]);
            assert_eq!(s.selected, vec![1]);
            assert!(handle_key(&mut s, &typed("e"), tx));
            assert_eq!(s.quick_filter, "Be");
            assert_eq!(s.visible, vec![1]);

            // With a filter, a space is part of it; nothing matches, so nothing
            // stays selected to be acted on unseen.
            assert!(handle_key(&mut s, &typed(" "), tx));
            assert!(s.visible.is_empty());
            assert!(s.selected.is_empty());

            // Backspace edits the filter rather than going up a level.
            let root = s.root.clone();
            assert!(handle_key(&mut s, &key(Key::Backspace), tx));
            assert_eq!(s.quick_filter, "Be");
            assert_eq!(s.root, root);
            assert_eq!(s.visible, vec![1]);

            // A shortcut is not typing.
            let ctrl_b = KeyEvent {
                key: Key::Text("b".into()),
                mods: rune::Mods { ctrl: true, ..Default::default() },
            };
            handle_key(&mut s, &ctrl_b, tx);
            assert_eq!(s.quick_filter, "Be");

            // Escape closes the bar, shows the whole folder and keeps the find.
            assert!(handle_key(&mut s, &key(Key::Escape), tx));
            assert!(!quick_filter_active(&s));
            assert_eq!(s.visible.len(), 3);
            assert_eq!(s.selected, vec![1]);

            // The last Backspace closes the bar too.
            assert!(handle_key(&mut s, &typed("g"), tx));
            assert_eq!(s.visible, vec![2]);
            assert!(handle_key(&mut s, &key(Key::Backspace), tx));
            assert!(s.quick_filter.is_empty());
            assert_eq!(s.visible.len(), 3);

            // The search box keeps its own typing.
            s.search_edit.focused = true;
            assert!(!handle_key(&mut s, &typed("a"), tx));
            assert!(s.quick_filter.is_empty());
            s.search_edit.focused = false;

            // Other pages keep jumping to a name instead.
            s.view = View::ThisPc;
            handle_key(&mut s, &typed("a"), tx);
            assert!(s.quick_filter.is_empty());
        });

        // A new tab drops the filter, and the tab left behind is saved whole.
        s.view = View::Files;
        s.quick_filter = "alp".into();
        refresh_visible(&mut s);
        assert_eq!(s.visible, vec![0]);
        new_tab(&mut s);
        assert!(s.quick_filter.is_empty());
        assert_eq!(s.tabs[0].visible.len(), 3);
    }

    #[test]
    fn filter_bar_select_all_and_backspace_never_leave_the_folder() {
        let key = |k: Key| KeyEvent { key: k, mods: Default::default() };
        let typed = |t: &str| key(Key::Text(t.into()));
        let ctrl_a = KeyEvent {
            key: Key::Command('a'),
            mods: rune::Mods { ctrl: !cfg!(target_os = "macos"), cmd: true, ..Default::default() },
        };
        let root = std::env::temp_dir();
        assert!(root.parent().is_some());
        let mut s = init();
        s.view = View::Files;
        s.root = root.clone();
        s.keep_order = false;
        s.groups.clear();
        s.entries = vec![
            make_test_entry("alpha.txt", "/x/alpha.txt", false, None),
            make_test_entry("Beta.md", "/x/Beta.md", false, None),
        ];
        refresh_visible(&mut s);
        let mut rt = rune::Runtime::new(init(), view, (800.0, 600.0), rune::Env::new(true, 1.0));
        rt.update(|_, tx| {
            // Ctrl+A selects the bar's text, not every row; a letter replaces it.
            assert!(handle_key(&mut s, &typed("a"), tx));
            assert!(handle_key(&mut s, &typed("l"), tx));
            assert!(handle_key(&mut s, &ctrl_a, tx));
            assert!(s.quick_filter_all);
            assert_eq!(s.selected, vec![0], "the rows' selection is untouched");
            assert!(handle_key(&mut s, &typed("b"), tx));
            assert_eq!(s.quick_filter, "b");
            assert!(!s.quick_filter_all);
            assert_eq!(s.visible, vec![1]);

            // Ctrl+A then Backspace clears the bar in one press.
            assert!(handle_key(&mut s, &typed("e"), tx));
            assert!(handle_key(&mut s, &ctrl_a, tx));
            assert!(handle_key(&mut s, &key(Key::Backspace), tx));
            assert!(s.quick_filter.is_empty());
            assert_eq!(s.visible.len(), 2);

            // Backspace pressed on past the empty bar stays in the folder.
            for _ in 0..5 {
                assert!(handle_key(&mut s, &key(Key::Backspace), tx));
                assert_eq!(s.root, root);
            }

            // After a pause, Backspace goes up a level again.
            s.quick_filter_backspace_at =
                Some(Instant::now() - QUICK_FILTER_BACKSPACE_HOLD - std::time::Duration::from_millis(1));
            assert!(handle_key(&mut s, &key(Key::Backspace), tx));
            assert_ne!(s.root, root);
        });
    }

    #[test]
    fn handle_key_guards_modals_menus_and_custom_hex_and_tab_close_clears_state() {
        let mut s = init();
        s.view = View::Files;
        s.entries = vec![make_test_entry("a.txt", "/fake/a.txt", false, None)];
        s.visible = vec![0];
        s.selected = vec![0];
        let rt = rune::Runtime::new(init(), view, (800.0, 600.0), rune::Env::new(true, 1.0));
        let mut dummy_tx_rt = rt;
        dummy_tx_rt.update(|_, tx| {
            let cmd_l = KeyEvent {
                key: Key::Text("l".into()),
                mods: rune::Mods { ctrl: !cfg!(target_os = "macos"), cmd: cfg!(target_os = "macos"), ..Default::default() },
            };
            let esc = KeyEvent { key: Key::Escape, mods: Default::default() };
            let del = KeyEvent { key: Key::Delete, mods: Default::default() };

            // Customize dialog consumes Ctrl+L and Delete, Escape closes it.
            s.customize_open = true;
            assert!(handle_key(&mut s, &cmd_l, tx));
            assert!(s.address_edit.is_none());
            assert!(handle_key(&mut s, &del, tx));
            assert!(s.dialog.is_none());
            assert!(handle_key(&mut s, &esc, tx));
            assert!(!s.customize_open);

            // Custom panel with focused hex input yields typing to text_input.
            s.custom_open = true;
            s.custom_hex.focused = true;
            let char_a = KeyEvent { key: Key::Text("a".into()), mods: Default::default() };
            assert!(!handle_key(&mut s, &char_a, tx));
            assert!(handle_key(&mut s, &esc, tx));
            assert!(!s.custom_open);

            // Open menu consumes Delete/Ctrl+L, Escape closes menu.
            s.menu = Some(Menu::Drop { kind: DropMenu::More, x: 10.0, y: 10.0 });
            assert!(handle_key(&mut s, &del, tx));
            assert!(s.dialog.is_none());
            assert!(handle_key(&mut s, &cmd_l, tx));
            assert!(s.address_edit.is_none());
            assert!(handle_key(&mut s, &esc, tx));
            assert!(s.menu.is_none());
        });

        // close_tab_at clears search, search_edit, dialog, and pending_refresh.
        let mut s = init();
        new_tab(&mut s);
        s.searching = true;
        s.search_edit.text = "query".into();
        s.dialog = Some(Dialog::BinEmpty);
        s.pending_refresh = Some(watch::Refreshed {
            path: PathBuf::new(),
            entries: Vec::new(),
            scan_ms: 0.0,
        });
        close_tab_at(&mut s, 1);
        assert!(!s.searching);
        assert!(s.search_edit.text.is_empty());
        assert!(s.dialog.is_none());
        assert!(s.pending_refresh.is_none());
    }

    #[test]
    fn timestamps_pre_1970_and_group_by_date_unifies_folders_and_files() {
        let pre = format_time(-86_400);
        assert!(!pre.is_empty());
        assert_ne!(month_label(Some(-86_400)), "Unknown date");

        let mut s = init();
        s.view = View::Files;
        s.keep_order = false;
        s.group_by_date = true;
        let same_day = 1_700_050_000i64;
        s.entries = vec![
            make_test_entry("doc.txt", "/x/doc.txt", false, Some(same_day + 10)),
            make_test_entry("sub", "/x/sub", true, Some(same_day)),
            make_test_entry("undated.bin", "/x/undated.bin", false, None),
        ];
        refresh_visible(&mut s);
        let headers: Vec<&str> = s.groups.iter().map(|(_, h)| h.as_str()).collect();
        let expected_day = metadata::format_local_date(same_day);
        assert_eq!(headers, vec![expected_day.as_str(), "Unknown date"]);
    }

    #[test]
    fn init_sets_prefs_sig_matching_current_state() {
        let s = init();
        assert_eq!(s.prefs_sig, prefs_signature(&s));
    }

    #[test]
    fn os_drag_end_clears_os_drag_state_and_bin_dialogs_confirm() {
        let mut s = init();
        s.os_drag = Some(vec!["C:\\x\\a.txt".into()]);
        let (tx_drop, rx_drop) = std::sync::mpsc::channel();
        s.osdrop_rx = Some(rx_drop);
        tx_drop.send(osdrag::OsDragMsg::End).unwrap();
        let mut rt = rune::Runtime::new(init(), view, (800.0, 600.0), rune::Env::new(true, 1.0));
        rt.update(|_, tx| {
            assert!(drain_osdrop(&mut s, tx));
        });
        assert!(s.os_drag.is_none());

        let item = fileops::BinItem {
            original: PathBuf::from("/x/deleted.txt"),
            content: PathBuf::from("/trash/deleted.txt"),
            info: PathBuf::from("/trash/deleted.info"),
            when: std::time::SystemTime::now(),
            size: 1,
            is_dir: false,
        };
        open_dialog(&mut s, Dialog::BinDelete { item });
        assert_eq!(dialog_buttons(s.dialog.as_ref()), vec![DialogButton::Cancel, DialogButton::Confirm]);
        press_dialog_button(&mut s, DialogButton::Cancel);
        assert!(s.dialog.is_none());
    }
}

#[cfg(test)]
mod theme_ui_tests {
    use super::*;

    fn contrast_ratio(a: Color, b: Color) -> f32 {
        let la = a.luminance();
        let lb = b.luminance();
        let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn custom_theme_prefs_round_trip_and_legacy_migration() {
        let store = format!("lyre-rune-theme-ui-test-{}", std::process::id());
        {
            let mut prefs = rune::prefs::Prefs::open(&store);
            let _ = prefs.set("theme", &theme::Theme::Custom.to_u8());
            let _ = prefs.set("custom_accent", &"#e85d8a".to_string());
            let _ = prefs.set("custom_dark", &false);
            let _ = prefs.set("fx_enabled", &true);
            let _ = prefs.set("fx_frosted", &true);
            let _ = prefs.set("fx_translucent", &false);
            let _ = prefs.set("fx_shadows", &false);
        }

        let mut legacy = init();
        load_prefs_from(&mut legacy, &store);
        assert_eq!(legacy.theme, theme::Theme::Custom);
        assert!(!legacy.dark);
        assert!(!legacy.custom.dark);
        assert_eq!(legacy.custom.accent_hex(), "#e85d8a");
        assert!((legacy.custom.panel_opacity - 1.0).abs() < 1e-6);
        assert!(legacy.custom.fx_frosted);
        assert!(!legacy.custom.fx_shadows);

        legacy.custom.surface_tint = 0.15;
        legacy.custom.panel_opacity = 0.68;
        legacy.custom.blur_radius = 20.0;
        legacy.custom.backdrop = theme::BackdropStyle::Mica;
        legacy.custom.corners = theme::CornerStyle::Rounded;
        legacy.custom.fx_borders = false;
        persist_to(&legacy, &store);

        let mut reloaded = init();
        load_prefs_from(&mut reloaded, &store);
        assert!((reloaded.custom.surface_tint - 0.15).abs() < 1e-6);
        assert!((reloaded.custom.panel_opacity - 0.68).abs() < 1e-6);
        assert!((reloaded.custom.blur_radius - 20.0).abs() < 1e-6);
        assert_eq!(reloaded.custom.backdrop, theme::BackdropStyle::Mica);
        assert_eq!(reloaded.custom.corners, theme::CornerStyle::Rounded);
        assert!(!reloaded.custom.fx_borders);

        let mut prefs = rune::prefs::Prefs::open(&store);
        for key in [
            "theme",
            "custom_accent",
            "custom_dark",
            "surface_tint",
            "panel_opacity",
            "blur_radius",
            "backdrop",
            "corners",
            "fx_enabled",
            "fx_frosted",
            "fx_translucent",
            "fx_shadows",
            "fx_borders",
            "settings",
            "window_size",
            "favorites",
            "recent",
            "pinned",
            "menu_hidden",
            "menu_shown",
            "shell_menu",
            "hidden_places",
            "update_check_startup",
            "prompt_default_manager",
            "show_protected",
            "show_extensions",
            "col_w",
            "rail_w",
        ] {
            let _ = prefs.remove(key);
        }
    }

    #[test]
    fn opening_custom_panel_preserves_saved_custom_dark_base() {
        let mut s = init();
        s.custom.dark = false;
        set_theme(&mut s, theme::Theme::Dark);
        assert!(s.dark);
        assert!(!s.custom.dark);

        open_custom_panel(&mut s);
        assert!(s.custom_open);
        assert_eq!(s.theme, theme::Theme::Custom);
        assert!(!s.custom.dark, "opening Custom must not overwrite saved custom.dark");
        assert!(!s.dark, "s.dark must resolve from s.custom.dark");

        // Reopening while already in Custom with dark custom base preserves true too.
        s.custom.dark = true;
        set_theme(&mut s, theme::Theme::Light);
        assert!(!s.dark);
        open_custom_panel(&mut s);
        assert!(s.custom.dark);
        assert!(s.dark);
    }

    #[test]
    fn built_in_themes_keep_text_on_the_accent_readable() {
        for theme in [theme::Theme::Dark, theme::Theme::Light] {
            let mut s = init();
            set_theme(&mut s, theme);
            let p = paint(&s, 1.0);
            // Primary buttons, chips and tick boxes put accent_ink on accent_fill.
            assert!(
                contrast_ratio(p.accent_fill, p.accent_ink) >= 4.5,
                "unreadable accent_ink on accent_fill, dark={}",
                s.dark
            );
            // The Quick Access pills fill with accent rather than accent_fill.
            assert!(
                contrast_ratio(p.accent, theme::contrast_ink(p.accent)) >= 4.5,
                "unreadable pill ink, dark={}",
                s.dark
            );
        }
    }

    #[test]
    fn custom_hex_validation_and_paint_contrast_and_panel_helpers() {
        let mut s = init();
        s.theme = theme::Theme::Custom;
        s.custom = theme::CustomTheme::default();
        s.custom.accent = c("#4cc2ff");
        s.custom.corners = theme::CornerStyle::Sharp;
        s.custom.panel_opacity = 0.72;
        s.custom.blur_radius = 16.0;
        s.custom.backdrop = theme::BackdropStyle::Acrylic;

        s.custom_hex.text = "ffd700".into();
        apply_custom_hex(&mut s);
        assert!(!s.custom_hex_invalid);
        assert_eq!(s.custom.accent_hex(), "#ffd700");

        s.custom_hex.text = "not-a-color".into();
        apply_custom_hex(&mut s);
        assert!(s.custom_hex_invalid);
        assert_eq!(s.custom.accent_hex(), "#ffd700");

        for dark in [false, true] {
            s.custom.dark = dark;
            s.dark = dark;
            for hex in ["#4cc2ff", "#ffd700", "#000000", "#ffffff", "#0078d4"] {
                s.custom.accent = c(hex);
                let p = paint(&s, 1.0);
                assert_eq!(p.radius, 4.0);
                assert!(
                    contrast_ratio(p.accent_fill, p.accent_ink) >= 4.5,
                    "unreadable accent_ink for {hex} dark={dark}"
                );
            }
        }

        let p = paint(&s, 1.0);
        assert!((panel_fill(&s, p).a - 0.72).abs() < 1e-6);
        assert_eq!(panel_blur(&s), Some(16.0));
        assert_eq!(panel_border(&s, p), Color::WHITE.alpha(0.12));
        assert!(panel_shadows(&s));
        assert_eq!(active_backdrop(&s), theme::BackdropStyle::Acrylic);
        assert!(os_backdrop_active(&s));

        s.custom.fx_borders = false;
        assert_eq!(panel_border(&s, p), Color::TRANSPARENT);
        s.custom.fx_enabled = false;
        assert!((panel_fill(&s, p).a - 1.0).abs() < 1e-6);
        assert_eq!(panel_blur(&s), None);
        assert!(!panel_shadows(&s));
        assert_eq!(active_backdrop(&s), theme::BackdropStyle::Opaque);
        assert!(!os_backdrop_active(&s));
    }
}
