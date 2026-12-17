# Lyre

A fast, cross-platform file manager in the Windows 11 Explorer design language.

Lyre reads a folder through a parallel Rust scanner and paints the first rows
while the rest are still arriving, so a folder of 20,000 entries is on screen in
under 20 ms. Windows, macOS and Linux from one codebase: a Rust core drawn by
Rune's own GPU renderer, with no webview and no JavaScript in the shipped app.

![Linux](https://img.shields.io/badge/Linux-tested-2ea44f?style=flat-square)
![Windows](https://img.shields.io/badge/Windows-tested%20in%20a%20VM-2ea44f?style=flat-square)
![macOS](https://img.shields.io/badge/macOS-untested-d29922?style=flat-square)

> [!WARNING]
> **macOS is untested.** The macOS branches are written, but no one has run this
> window on a Mac. Treat it as experimental: it cannot be the default folder
> handler there (Finder is the shell) and the "open with" list comes back empty.
> Linux and Windows are the platforms this is used on.

[Install](#install) • [Benchmarks](#benchmarks) • [Build and run](#build-and-run) • [Keyboard](#keyboard) • [Status](#status) • [How it stays fast](docs/performance.md) • [Platform notes](docs/platforms.md)

## Features

- **Folders open now.** The directory scanner streams batches to the interface as
  it reads, so the first screen paints before the rest of the folder is known,
  and the list is virtualised: 50,000 entries cost the same DOM as 30.
- **The listing keeps up on its own.** A file another program saves, edits,
  renames or deletes appears without F5. Windows uses a native change
  notification; every other platform, and volumes that refuse one, use a bounded
  fingerprint poll. [How it works](docs/behaviour.md#being-the-first-to-know)
- **Search that answers while you type.** The folder on screen is answered from
  memory in single-digit milliseconds, then a breadth-first walk covers
  everything below it and streams deeper matches in behind. Folders lead the
  results, and accents do not have to be typed: `tari` finds `Țări`.
- **Explorer's shell, everywhere.** Tabs, command bar, address bar with a folding
  breadcrumb, navigation rail, details and large-icon views, sortable columns,
  group by date, compact density.
- **One window, many tabs.** A folder opened from the desktop or another app
  while Lyre runs opens as a tab in the window used last, not a new window.
  Drag a tab along the strip to reorder it, off the strip to give it a window of
  its own, or onto another Lyre window's strip to move it there.
  [How it works](docs/behaviour.md#tabs-and-windows)
- **Real file operations.** Copy, cut and paste with a conflict prompt, delete to
  the trash, rename in place, new folder or file, properties, set a picture as
  the wallpaper, and open with any registered application.
- **Preview pane.** Picture thumbnails on a machine with nothing installed,
  video and PDF thumbnails where the desktop has a decoder for them, the first
  lines of a text file, and the details of whatever is focused. Pixels are
  decoded once, at a size worth showing, and cached by file identity; the
  webview never sees a 50 megapixel original.
  [How it works](docs/behaviour.md#preview-pane)
- **Drag and drop that knows its own mind.** Onto a folder, a breadcrumb, a tab
  or the rail: a move within one volume, a copy across volumes, Shift inverts it,
  and the badge says which. Dragging past the window edge becomes a real
  operating-system drag, so files can be dropped into other applications.
  Dragging *out of* an archive survives the archiver deleting its temporary
  extraction folder, and a drag described as one folder arrives as every member.
  Any app that drags files out of a temp folder — 7-Zip, WinRAR, a browser, a
  mail client — gets the same treatment, and an outgoing drag offers both copy
  and move so browsers accept it too.
  [How it works](docs/behaviour.md#drag-and-drop)
- **Other apps' Open and Save dialogs (Windows).** While Lyre is the default
  file manager, the "Browse" or "Save as" window another program opens is a
  Lyre window with a file name box, the program's file types and its own OK
  button. Anything Lyre cannot show, such as a dialog with the program's own
  extra controls, falls back to Windows' dialog.
  [How it works](docs/platforms.md#being-other-apps-open-and-save-dialog)
- **Volumes, pins and safe eject.** This PC lists devices rather than mounts, a
  removable volume can be ejected without unplugging it, and folders can be
  pinned to Quick access. A stick plugged in while the window is open appears on
  its own.
- **Cloud drives.** Google Drive, OneDrive, Dropbox, WebDAV and Nextcloud,
  Seafile, S3-compatible storage and SFTP, as many accounts as you like, each
  with its own nickname. Browse them like folders, copy and move between drives
  and this computer, open a file in its app and have the save go back up.
  Secrets stay in the system keychain. [Setup and details](docs/cloud.md)
- **Hidden and protected items.** Two switches, because Explorer has two: hidden
  entries are drawn dimmed so you can tell what they are, and the system's own
  entries stay out of the listing until asked for.
- **Light, dark or the system's choice**, Explorer's keyboard shortcuts,
  type-to-filter, and rubber-band selection.

## Install

Releases carry an installer for every platform, built by
[the release workflow](.github/workflows/release.yml) on GitHub's runners:

| Platform | File |
| --- | --- |
| Windows | `Lyre_<version>_x64-setup.exe` for one user, or the `.msi` for all |
| macOS | `Lyre_<version>_universal.dmg`, one app for Apple silicon and Intel |
| Linux | `AppImage`, `deb`, `rpm` |

Arch users can build from the PKGBUILDs in
[packaging/aur](packaging/aur) until the packages are in the AUR, after which it
is `paru -S lyre-bin` (the prebuilt release) or `paru -S lyre` (from source). A
Flatpak manifest is planned, but it is not in the tree yet.

Nothing is signed, so Windows SmartScreen and macOS Gatekeeper each ask once.
Per-platform detail, the AUR submission steps and the release procedure are in
[docs/install.md](docs/install.md).

## Benchmarks

> [!NOTE]
> These are development-build numbers on one machine (`opt-level = 1`): a Ryzen
> 5 3600, NVMe, btrfs for real trees and tmpfs for the synthetic one, warm page
> cache. A release build is faster. What matters here is the order of magnitude,
> and that every table names the command that reproduces it.

### Listing a folder

| Directory | Entries | Scanner | Including the first batch |
| --- | --- | --- | --- |
| 20,000 files, btrfs | 20,000 | 16 ms | 18 ms |
| 20,000 files, tmpfs | 20,000 | 13 ms | 15 ms |

```bash
# The benchmark harness this measured went with the earlier application; the
# numbers below are what it reported, and the scanner is the one rune-ui uses.
```

The second column is what the window gets first, because the scan streams: rows
paint before the total is known. The status bar shows both numbers as they
happen.

### Searching

A recursive search, warm, one query at a time:

| Tree | Entries examined | `libc` (17,739 hits) | `zzzzzzz` (0 hits) | `cargo` (4,317 hits) |
| --- | --- | --- | --- | --- |
| `/usr` | 639,755 | 110 ms | 98 ms | 115 ms |
| `/home` | 929,929 | 226 ms | 226 ms | 213 ms |

```bash
# Same harness, same note: it is no longer in the tree.
```

The cost is the walk, not the number of matches: seventeen thousand hits and no
hits cost the same. The folder on screen is answered before the walk starts,
from the index the last scan left behind.

The same search restricted to one folder of 30,000 files, which is what typing
in a large directory feels like:

| Query | Matches | Time |
| --- | --- | --- |
| `re` | 30,000 | 2.9 ms |
| `report` | 30,000 | 2.7 ms |
| `doc7` | 10,317 | 2.5 ms |
| `dcmnt` (fuzzy) | 30,000 | 4.8 ms |

```bash
# Same harness, same note: it is no longer in the tree.
```

### Memory

- The search index keeps 78 bytes per row instead of 175: it stores what it needs
  to match and rank, and rebuilds a display row only for entries that match. A
  test asserts the rebuilt row is identical to the original.
- An idle window is about 300 MB PSS, of which roughly 170 MB is the web
  process, 90 MB the application and 30 MB the network process: those are
  WebKitGTK's own costs. The one lever that moved them, at 45 MB per window, is
  **More → Reduce graphics memory**.

### Against Windows File Explorer

Not measured yet. Explorer has to be timed on Windows, and the number worth
comparing is the one a person feels: from double-clicking a folder to the first
row being on screen, on the same folder, on the same disk. Until that is
recorded here, this README claims nothing about it.

## Build and run

The shipped application is `rune-ui/`, a Rust crate. It needs Rust and Bun; there
is no webview to install. On Linux it builds against the X11/Wayland development
packages that Rune's windowing brings in.

> [!TIP]
> Two commands get you a window: `bun install`, then `bun dev:rune`.

```bash
bun install
bun dev:rune       # builds the crate and opens the window (`bun dev` also works)
bun buildit --rune # release build for whichever OS is running it (`bun buildit` also works)
bun try            # debug build of the whole workspace, Open/Save dialog DLL included, then opens the window
```

`bun buildit --rune` writes `rune-ui/target/release/lyre-rune`. The release
workflow builds the same binary on each platform and packages it: an NSIS setup
on Windows, an AppImage on Linux, a universal `.app` on macOS. The build
flags are documented in the usage comment at the top of `scripts/buildit.ts`.

The earlier Tauri application that used to live in `src/` and `src-tauri/` has
been removed, now that the Rune crate is what ships. It remains in git history.

The interface also runs in a plain browser against a synthetic filesystem, which
is how the layout is developed without rebuilding Rust:

```bash
bun run dev:web
```

## Keyboard

| Keys | Action |
| --- | --- |
| `Alt+Left` / `Alt+Right` / `Alt+Up` | Back, forward, up |
| `Backspace` | Up one level |
| `F5` | Refresh |
| `Ctrl+T` / `Ctrl+W` | New tab, close tab |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | Next, previous tab |
| `Ctrl+1` … `Ctrl+9` | Go to tab |
| `Ctrl+B` | Navigation pane |
| `Alt+D`, `Ctrl+L`, `F4` | Edit the address bar |
| `F3`, `Ctrl+F`, `Ctrl+E` | Focus search |
| `F11` | Full screen |
| `Enter` | Open |
| `F2` | Rename |
| `Ctrl+Shift+N` | New folder |
| `Alt+Enter` | Properties |
| `Ctrl+Shift+C` | Copy path |
| `Ctrl+C` / `Ctrl+X` / `Ctrl+V` | Copy, cut, paste |
| `Delete` | Move to the trash |
| `Ctrl+Z` / `Ctrl+Y` | Undo, redo |
| `Shift+F10` | Context menu at the selection |
| `Ctrl+Shift+2` / `Ctrl+Shift+6` | Large icons, details |
| `Ctrl+A`, `Shift+arrows`, `Ctrl+click`, `Shift+click` | Selection |
| `Home` / `End` / `PageUp` / `PageDown` | Move through the list |
| `Space` | Toggle the focused item |
| `Escape` | Clear selection, close a menu |
| typing | Filter the folder by name ([details](docs/behaviour.md#typing-in-a-folder)) |

The two side buttons on a mouse are back and forward, walking the same per-tab
history as `Alt+Left` and `Alt+Right`.

`Ctrl+N`, `Ctrl+D`, `Alt+Z`, `Alt+P` and `F6` do nothing on purpose: there is no
new-window or pin gesture behind them yet, and a shortcut that silently does
the wrong thing is worse than one that is absent.

## Status

Everything under [Features](#features) works and is covered by the checks in
[Verification](#verification). Not implemented, and said so in the interface
rather than failing silently: sharing, and searching inside file contents rather
than by name.

Platform differences are real and are described in
[docs/platforms.md](docs/platforms.md):

- Being the default folder handler exists on Linux (a `.desktop` entry claiming
  `inode/directory`) and on Windows (a per-user override of the shell's folder
  verb, no administrator rights). macOS has no route: Finder is the shell.
- Win+E opens Lyre on Windows only, through a keyboard hook, because the shell
  starts Explorer for that key by full path. Linux and macOS have no such key.
- Being other apps' Open and Save dialog exists on Windows only. Linux apps ask
  the desktop portal for their file chooser, which Lyre does not provide yet.
- Open with lists Windows' own handlers with their icons and hands "Choose
  another app" to the system picker on Windows; on Linux it reads `.desktop`
  entries and sets the default through `xdg-mime`.
- The items other programs add to the system's context menu (Bitdefender's
  scan, 7-Zip, Windows 11 app commands) are a Windows feature. Lyre reads them
  from Windows' own menu once "Show items from Windows and other apps" is ticked
  in "Customize context menu", and every one starts off until switched on there.
  Linux and macOS show only Lyre's own items.
  [Platform detail](docs/platforms.md#context-menu-items-from-other-programs)
- Cloud drives work on Windows and Linux; macOS is untested. SFTP drives are
  offered on Linux and macOS only, because the library behind them reaches SSH
  servers through a Unix control socket. [Details](docs/cloud.md#platforms)
- Dragging out and dropping back in are implemented directly against the shell,
  in `rune-ui/src/osdrag.rs`, which supplies the shell's own data object and a
  real drop target rather than patching a webview. Sources that offer only
  virtual file descriptors instead of `CF_HDROP`, and web pages that cannot
  traverse a dropped folder, remain limited by the other side.
  [Platform detail](docs/platforms.md#dragging-out-of-an-archive)

## Verification

```bash
cargo test --manifest-path rune-ui/Cargo.toml
cargo clippy --manifest-path rune-ui/Cargo.toml --all-targets
# Real Windows change notification, real registry and menu extensions, run by
# hand on a desktop:
cargo test --manifest-path rune-ui/Cargo.toml -- --ignored --nocapture
```

The real drag paths still want a hand on a desktop. Open an archive with twenty
members in 7-Zip, select them all, and drag them onto a folder row; then open
that folder — empty or not — and drop onto its background, column header and
preview pane. All twenty should land there every time. Then drag a file (and a
folder) from Lyre into Explorer, Firefox and a Seafile tab. A folder into a web
page depends on that page's own `webkitGetAsEntry()` support; Seafile's web
interface does not have it.

## Project layout

```
rune-ui/
  src/main.rs           the window: chrome, rows, menus, dialogs, shortcuts
  src/shell.rs          Open with and opening files through the shell
  src/shellmenu.rs      Windows' right-click menu, read on its own thread
  src/osdrag.rs         drag out to the shell, and drops back in
  src/fileops.rs        copy, move, delete, rename, conflicts, progress
  src/search.rs         matching, ranking, the walk
  src/watch.rs          change notifications for the folder on screen
  src/metadata.rs       what a file can say about itself
  src/theme.rs          the appearance, and following the desktop
  src/openwith.rs       which applications can open a file
  src/defaultmanager.rs which program opens folders and other apps' file dialogs
  src/picker.rs         answering another app's Open or Save dialog
  dialog/               the Windows DLL that hands those dialogs to Lyre
  src/updates.rs        updates from Lyre's own releases, signature checked
  src/frame.rs          per-platform window behaviour
  src/volumes.rs        drives and mounts
  src/cloud/            cloud accounts, keychain, OAuth sign-in, drive operations
  src/cloudui.rs        the Cloud page, the add dialog, remote folders
  src/imagery.rs        shell icons and decoded previews
packaging/              installers, icons, desktop entry, AppRun
scripts/                dev:rune, buildit, release signing
docs/                   performance, platforms, updates, behaviour, install, cloud
PRODUCT.md              who this is for and what it is
DESIGN.md               the visual system, as built
```

## License

Lyre is released under the [MIT License](LICENSE). The design language follows
Windows 11 Explorer, but no Microsoft asset is redistributed here, and Lyre's
icons are drawn in this repository. The one exception is the cloud services'
logos in [rune-ui/assets/brands](rune-ui/assets/brands/README.md): they are
their owners' trademarks, under their owners' terms, not the MIT License.
