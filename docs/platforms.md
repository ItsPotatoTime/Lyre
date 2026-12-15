# Platform notes

The three platforms answer "open this folder" and "open this file" differently
enough that the differences are not cosmetic. What follows is what Lyre does on
each, and where a platform makes something impossible it says so rather than
pretending.

**macOS is the untested one.** Linux and Windows are used; the macOS branches are
written but have not been run on a Mac, so read them as intent rather than
experience.

## Being the default folder handler

### Linux

Lyre registers as the handler for `inode/directory`: a `.desktop` entry in
`~/.local/share/applications` declaring that type, set with `xdg-mime default`.
Folders then open here whether they come from the desktop or from another
application. The entry uses `%U`, so the folder arrives as an argument and the
first tab opens it rather than Quick Access.

The window offers this once at startup. "Never show this again" is stored as a
preference, and the More menu can turn the offer back on or act on it directly.

### Windows

Windows has no equivalent *setting*: Explorer is the shell, and folders are part
of it rather than a file type that can be associated. What third-party file
managers do instead, and what Lyre does, is override the command the shell runs
for the classes a folder open passes through. It is a per-user registry change
under `HKCU\Software\Classes`, so it needs no administrator rights:

- `Directory\shell\open` and `explore`, which is the class a folder path
  resolves to.
- `Folder\shell\open` and `explore`, for shell items that are not paths.
- `Drive\shell\open` and `explore`, for a volume opened from This PC.
- `CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}\shell\opennewwindow`, the File
  Explorer folder's own new-window verb, for anything that invokes it directly.

The machine's own `Folder` and CLSID commands carry a `DelegateExecute` handler
that runs inside Explorer, so that value is cleared alongside each command;
without it the inherited delegate wins and the command is never run.

Every value that is replaced is recorded first, under
`%LOCALAPPDATA%\Lyre\folder-handler.json`, and "Stop opening folders with Lyre"
puts back what was there rather than guessing at a default. A value another
application has taken over since is left alone rather than clobbered.

The honest caveats: this is a registry override rather than a supported API.
Anything that launches Explorer by full path still gets Explorer, which includes
"Show in folder" and "Open file location" (they call `explorer.exe /select,`) and
a second double-click inside an Explorer window, because that window navigates
itself. A launch the window cannot serve is handed to `explorer.exe` instead of
being dropped: a `/select`, a `shell:` namespace, a `::{CLSID}`, or one of
Explorer's own switches. A file argument opens the folder that holds it.

### Win+E on Windows

Win+E is not one of those verbs. Measured on Windows 11 25H2, the key spawns a
new process, `"C:\Windows\explorer.exe" ::{52205FD8-5DFB-447D-801A-D0B52F2E83E1}`.
That is a full path, so it consults neither the CLSID verb nor `App Paths`, and
no registry key can intercept it. What can be intercepted is the keystroke, so
while Lyre is the folder handler a low level keyboard hook takes Win+E and opens
a Lyre window instead. rustyfiles does the same, for the same reason.

The hook lives in a helper process, `Lyre.exe --win-e-helper`, not in a window:
a low level hook is not reliably called while a window of the process that
installed it has the foreground. Every Lyre window starts the helper if it is not
running, a named mutex keeps it to one, and it stops once no Lyre window is left.
It has one hidden window, which the installer closes so the executable can be
replaced.

The hook runs on a thread of its own and its callback does nothing slow, because
the system stops consulting a hook that answers late. Four details come from
rustyfiles' key layer:

- A taken press is masked with one key no keyboard has (0xE8). Without it the
  shell sees the Windows key go down and up with nothing between, and opens Start
  on the release.
- The repeats and the release of a taken `E` are swallowed too, so a held key
  opens one window and the program in front never sees half a key.
- Injected keys are never taken.
- Whether the Windows key is down is asked of the keyboard when `E` is pressed.
  Win+L locks the session before the hook sees the release, and a remembered
  state would then take every later `e`.

Win+Shift+E, Win+Ctrl+E and Win+Alt+E are left alone. The helper allows the new
window to take the foreground before starting it, since otherwise it opens behind
the window that had the keyboard. Each press writes one line to
`%LOCALAPPDATA%\Lyre\hotkey.log` saying whether it was taken or why not, which
is what makes "Win+E still opens Explorer" answerable without a debugger.

### Win+E with Lyre closed

With every window closed the helper stops, and Win+E goes back to Explorer.
"Take Win+E even with Lyre closed" in the More menu registers `LyreWinE` under
`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, which starts
`Lyre.exe --win-e-agent` with the session, and starts it at once. That is the same
helper, which then stays while the entry is there; turning the switch off ends it
once no window is left. Making Lyre the default turns the switch on; the More
menu item turns it off. "Stop opening folders with Lyre" and the uninstaller
remove the entry too. rustyfiles' "instead of Explorer" mode does the same: it
starts with Windows and waits in the background.

The alternative would be an Image File Execution Options shim on `explorer.exe`.
It catches more, because Win+E, the taskbar button, the Start menu entry and even
`explorer.exe /select,` all launch that image, and it needs no resident process.
It also intercepts the shell's own startup, where the shim has to relaunch a
renamed copy of the real Explorer, so a stale copy or one wrong switch means no
desktop at logon. That is not a risk worth taking for one hotkey.

### macOS

No route at all: Finder is the shell and offers nothing equivalent.

## Being other apps' Open and Save dialog

### Windows

Programs that show a file dialog ask COM for Windows' `FileOpenDialog`
(`{DC1C5A9C-E88A-4dde-A5A1-60F82A20AEF7}`) or `FileSaveDialog`
(`{C0B4E2F3-BA21-4773-8DBA-335EC946EB8B}`). A server registered for those
classes under `HKCU\Software\Classes\CLSID` wins over the machine's, for that
user and without administrator rights, so "Make default" registers
`lyre_dialog.dll` there alongside the folder verbs, and "Stop opening folders
with Lyre" puts back whatever was there before (another file manager's dialog,
or nothing). The previous values go into the same `folder-handler.json` backup.

Other programs load the registered DLL and keep it open, so it is a copy per
version under `%LOCALAPPDATA%\Lyre\dialog\<version>\`, with `lyre-exe.txt` beside
it naming the executable to start. An update can then replace the installed
files, and the next start of Lyre moves the registration to the new copy. A
handler made default before this feature existed gains the dialogs the same way.

Each dialog object the DLL hands out wraps Windows' own, taken straight from
`comdlg32.dll`: every call the program makes is recorded and passed on. `Show`
starts `Lyre.exe --pick <pipe>` and sends the request (mode, title, file types,
start folder, file name) over a named pipe that only that executable may answer.
The program's window is disabled and its messages keep flowing while the picker
is open. The picker is the normal window with a bar along the bottom: a file name
box, the file types, OK and Cancel, and "Use Windows' dialog" to show the system
dialog for this one pick. Opening a file answers with it; Enter or OK answers
with the name typed or the selection. A Save adds the extension of the type
showing and asks before replacing a file when the program asked for that. A
default start folder gives way to the folder last picked in for that program, as
Windows' dialog remembers it.

Windows' own dialog is shown instead, already set up as the program asked, when:

- the program adds its own controls to the dialog (`IFileDialogCustomize`);
- Lyre cannot be started, does not answer, or closes the pipe without answering;
- the program is part of the shell (`explorer.exe` and its hosts), one of the
  programs known to need the real object (`PickerHost.exe`, SolidWorks,
  Windows Terminal), or a process with a known hooking agent loaded;
- the program is listed, one name per line, in
  `%LOCALAPPDATA%\Lyre\dialog-windows-apps.txt`, or runs with
  `LYRE_WINDOWS_DIALOG=1` in its environment.

`%LOCALAPPDATA%\Lyre\dialog.log` says, per dialog, which program asked and how
it read the answer. `LYRE_DIALOG_TRACE=1` adds every call. If the DLL is removed
without "Stop opening folders with Lyre" or the uninstaller, programs fail to
open their dialogs. Starting Lyre and choosing "Stop opening folders with Lyre"
fixes it, and so does this command:

```powershell
Remove-Item -Recurse "HKCU:\Software\Classes\CLSID\{DC1C5A9C-E88A-4dde-A5A1-60F82A20AEF7}", "HKCU:\Software\Classes\CLSID\{C0B4E2F3-BA21-4773-8DBA-335EC946EB8B}"
```

The limits: the registration covers 64-bit programs only, because 32-bit ones
read a separate registry view and would need a 32-bit DLL. Programs running as
administrator ignore per-user classes and always get Windows' dialog. Programs
that still use the older `GetOpenFileName` API may get Windows' dialog too,
because that API does not have to go through these classes.

The DLL is adapted from [rustyfiles](https://github.com/gelenmedya/rustyfiles)'
`rf-dialog` crate under the MIT license (`rune-ui/dialog/LICENSE-rustyfiles`),
including the fixes it found for WPF, Qt, Firefox, .NET and print drivers.

### Linux and macOS

Not provided. Linux programs ask the desktop portal
(`org.freedesktop.portal.FileChooser`) for a file chooser, and replacing it means
a portal backend running as a D-Bus service. macOS draws its panels inside the
asking program and offers no replacement.

## Open with

**Linux** is open. The MIME type comes from `xdg-mime`, the candidates come from
the `.desktop` entries the desktop itself reads, opening goes through
`gio launch`, and the default is a single file rewritten by `xdg-mime`.
Everything can be listed and changed from inside the window.

**macOS** keeps the same three answers in LaunchServices. The type is the UTI the
system resolves for the file's extension, the candidates and the current default
are role handlers for that UTI, and both are readable and settable through its C
API, so the window lists the bundles and "Always use this application" is
honoured. An application launches by bundle id through `open -b`.

**Windows** lists its applications from the registry; only the default is out of
reach. A candidate is a ProgID named under the extension's `OpenWithProgids`,
listed in `SystemFileAssociations\.ext\OpenWithList`, or accepted by an
`Applications\<exe>\SupportedTypes` entry. The name shown is the executable's own
`FileDescription`, which is the string the shell itself uses, so the list reads
"Firefox" rather than "firefox". The *default* is a `UserChoice` key carrying a
hash Windows validates, so writing it is tampering that the OS reverts: changing
it goes through `SHOpenWithDialog`, which is what Explorer itself calls for
"Choose another app", and the window offers exactly that. Picking a row still
opens the file once, in that application, without touching the association.

## Context menu items from other programs

The "Other programs" section of a right-click menu is a platform feature, not a
portable one. Each desktop keeps its own registry for these items, and Lyre can
only read the Windows one today.

**Windows** reads three kinds of registration.

A *verb* is a key under `HKCR\<class>\shell` holding a command to run. A verb
that declares `SubCommands`, or an `ExtendedSubCommandsKey`, opens a submenu;
those children are enumerated too, and they run through their own command line,
because the shell resolves a nested name while drawing a menu rather than by
name. A verb marked `Extended` is listed rather than dropped: it is real, and
Explorer only shows it with Shift held. `LegacyDisable` still retires one.

A *handler* is a COM object under `HKCR\<class>\shellex\ContextMenuHandlers`.
Its items exist nowhere in the registry: 7-Zip's "Add to archive" and
FineReader's commands are built by their DLL when asked, through
`IContextMenu::QueryContextMenu`, which is what Explorer does. Reading them means
loading that DLL into this process, where a broken extension can take the window
down, so it never happens on its own. The customize list shows every handler by
name with the server it comes from, and loads one only when its switch is turned
on; its items then appear individually, and can be switched and run like any
other item. An item is remembered by what it says rather than by the ordinal it
was given, because a handler numbers its items per file.

A *sparse-package* command is a Windows 11 `IExplorerCommand` handler. Those are
not read at all: they are activated through COM and their menu is drawn by the
package, so neither their items nor their wording is reachable from the registry.

None of these items are shown on first install. Every one starts off and is
switched on individually in "Customize this menu", which groups them by the
program that provides them and opens a group on hover, because installing a
program should not change what a right-click does. Lyre's own items are the ones
that start on. Rows that repeat something Lyre already offers under the same name —
Windows' "Add to Favorites" against Lyre's "Add to favorites", for example — are
left out of the list rather than shown twice.

A handler is told what is selected through one of `IShellExtInit`,
`IInitializeWithItem` or `IInitializeWithFile`, and Lyre tries all three. Every
registration that exists but could not be read is listed under "Customize this
menu" as a warning naming the program, the class id and the reason. That list is
where to look when an expected item is missing.
`cargo test print_what_the_installed_handlers_offer -- --ignored --nocapture`
prints the same information for the whole machine.

**Windows 11's modern menu is a third kind, and is not supported yet.** An app
can declare `windows.fileExplorerContextMenus` in a sparse MSIX package and
implement `IExplorerCommand`. Bitdefender's "Scan with Bitdefender" is exactly
this: `BDContextualPack.msix` registers CLSID
`325C7BE3-E00C-4943-ADC1-2387FD06E08E` for `*`, `Directory` and `Drive`. It
creates no verb key and no `ContextMenuHandlers` key, so the classic walk sees
nothing. Packaged COM classes are indexed under `HKCR\PackagedCom\ClassIndex`,
but the index does not say which are menu commands or which item types they apply
to — that lives in the package manifest. The shell's own `IContextMenu` does not
expose `IExplorerCommandProvider` either, so there is no generic enumeration a
separate application can borrow. Lyre can create such a command and read its
title, but discovering them all needs package-manifest reading and a full
`IExplorerCommand`/`IShellItemArray` implementation. The customise list states
this gap rather than leaving someone hunting for an item that cannot appear.
Cascading `SubCommands` verbs are also named as unsupported rather than dropped.

`cargo test print_shell_verb_registrations -- --ignored --nocapture` prints the
classic verb keys and the installed packaged-COM packages side by side.

**Linux** and **macOS** report that the section is unsupported, give the reason
in that platform's own terms, and show only Lyre's own items. On Linux the
equivalent registrations are `[Desktop Action ...]` blocks in `.desktop` files;
reading them is a separate feature, not a fallback that can be improvised. On
macOS, Finder keeps its menu extensions to itself and does not let another
application enumerate them. Neither platform calls a Windows API, shows a
Windows-shaped message, or offers an item that cannot run.

## Hidden and protected items

Two different things keep an entry out of a listing, and they are two switches
because Explorer treats them as two.

An entry is **hidden** when its name begins with a dot, or when it carries the
hidden attribute on Windows. "Show hidden items" in the View menu brings those
back, drawn dimmed so a list that is showing them still says which ones they
are: the name takes the dim tone (`--text-hidden`, 5.1:1 light and 5.3:1 dark)
and the picture drops to 55 percent, and both return to full strength once the
row is selected or focused.

An entry is **protected** when the system marks it as its own, which on Windows
means `FILE_ATTRIBUTE_SYSTEM`: `pagefile.sys`, `hiberfil.sys`, `bootmgr`,
`$Recycle.Bin`, `System Volume Information`, `Config.Msi`, the `DumpStack` logs.
Explorer keeps those out of the list even with hidden files turned on, and that
was the listing difference worth fixing: with hidden items shown, Lyre was
offering files Explorer would not. "Show protected operating system items" is off
by default, so the default listing is the one Explorer shows, and switching it on
lists everything the volume holds. No other platform marks entries this way, so
there the switch has nothing to reveal.

The reverse difference stays, and is worth knowing: a leading dot hides a name on
every platform here, because that is what a dot means everywhere except Windows,
where Explorer has no such rule and lists `.gitignore` normally. Explorer's own
rule is the file attribute, which is read as well.

Both filters are applied in the scanner and again in every path through search,
including the folder walk, the descent into subfolders and the rows answered from
a cached index, so a count can never disagree with the list.

## Watching a folder for changes

The window tells the Rust core which single folder is on screen, and the core
answers with `folder-changed` when its contents move. The interface then re-runs
the same streaming scan a manual F5 would. No new dependency is involved.

**Windows** uses `ReadDirectoryChangesW` with one outstanding overlapped read. It
fires on names, attributes, size, creation and last write, so an edit in place is
seen as well as an arrival. The read is issued with `FILE_FLAG_OVERLAPPED` and
collected with `GetOverlappedResult`; on the way out it is cancelled before the
buffer is dropped, which is the part that is easy to get wrong. Stopping is
checked on a 200 ms wait rather than interrupting a blocked call.

**Linux, macOS and any volume that refuses a notification** — network shares are
the usual case — fall back to comparing a fingerprint of the entries: names,
lengths, modified times and whether each row is a folder, hashed in sorted
order. That is plain `std`, so it is the same code on every platform and is
covered by unit tests. The cost is one metadata read per entry each time it is
checked, so the interval grows from 500 ms for a small folder to 3 s at twenty
thousand rows. Native watchers on Linux and macOS (inotify and FSEvents) would
remove that periodic work; they are not implemented yet.

One thread watches one folder and is replaced whenever the folder changes. It
never walks into subfolders: Lyre lists immediate children, and a change deep in
a tree is not a change to the listing on screen. Search results are not re-run
automatically, because repeating a recursive walk on every change is far more
expensive than the folder listing it would refresh.

## Dragging out of an archive

An archiver's drag is not a file drag. 7-Zip and WinRAR extract the selected
members into a throwaway folder (`%TEMP%\7zE9A2F\`, `%TEMP%\Rar$EXa0.123\`),
describe them with `CF_HDROP`, and delete that folder as soon as `DoDragDrop`
returns. Two things then go wrong for a webview-based file manager:

- The drag can name the *parent* extraction folder instead of its members, so a
  twenty-file extraction arrives as one folder.
- wry reads `CF_HDROP` inside `IDropTarget::Drop`, but Tauri queues the event to
  the app with `PostMessageW`. By the time the interface asks to paste, the
  source has often removed every path it just named.

There is a third problem, and it rules out an event-loop-only fix: 7-Zip offers
two different `CF_HDROP` payloads. At `DragEnter` it names only the *empty* temp
folder, and the extraction happens lazily inside the first `GetData` after the
button is released — that is, inside `IDropTarget::Drop`. The files exist for a
few milliseconds, between wry reading the final paths and the source's cleanup.

**A small patched wry closes the gap.** `vendor/wry` calls a process-global,
dependency-free hook synchronously from `IDropTarget::Drop`, after the paths are
collected and before `DragFinish`. At that point the files are present and the
source still owns them. Rust hard-links every dropped path that lives under the
system temp directory into a `lyre-drop-*` folder, expands a lone `7zE…` or
`Rar$…` container into its members, and hands those stable paths to the paste.
Detection is generic: any temp path counts, so an unrecognised archiver, a
browser attachment or a mail client works without another special case. A byte
copy covers volumes that cannot link; the source file is never renamed away,
since it may still be open. Files outside temp are never staged. Because this
runs on the drop target's thread the walk is bounded at 4096 items, so a source
that names a huge temp tree cannot freeze the window. The staging folder is
removed when the paste finishes, and a drag that leaves without a drop is
released after a short grace period.

Linux and macOS have no such hook, so they use `WindowEvent::DragDrop` and the
window's own collection as fallbacks. Both are still correct for a source that
keeps its files until the drop, and the whole snapshot is `std::fs` throughout.
Folders left behind by a crashed run, or by a paste dismissed at the conflict
prompt, are swept at the next startup once they are six hours old. A folder
already handed to a paste is never reclaimed by a later drop, however long the
copy takes.

## Dragging out of Lyre

The patched `vendor/drag` advertises `DROPEFFECT_COPY | DROPEFFECT_MOVE` instead
of a single effect. Upstream offered only the requested mode, and Lyre defaulted
to *move* for a same-volume drag; a browser's drop target wants a copy, the two
sets did not intersect, and the drop was refused. Explorer still moves when it
moves, and a web page can copy. Lyre never deletes the source itself: an
optimised move belongs to the target.

`DoDragDrop` is a modal loop that must start while the button is down. The
plugin module and the drag icon are now warmed at startup, leaving one IPC call
on the handoff path; a pointer release that arrives first abandons the drag
instead of dropping the files onto whatever window is under the cursor. A drop
delivered to Lyre's own window while it is the drag source is ignored.

## Maintaining the vendored patches

`src-tauri/Cargo.toml` has a `[patch.crates-io]` section pointing at
`vendor/wry` (0.57.1) and `vendor/drag` (2.1.1), plus the local
`vendor/lyre-drophook` crate that both wry and Lyre share. The changes are
marked with `Lyre patch` comments:

- `vendor/wry/src/webview2/drag_drop.rs` — invoke the hook on `Enter`, `Drop`
  and `Leave`; the `Drop` call is the important one.
- `vendor/drag/src/platform_impl/windows/mod.rs` — offer both drop effects.

When either dependency is upgraded, copy the fresh source into `vendor/` and
reapply those comments; `cargo check` will fail loudly if the hook is missing,
because `dropstage::install()` registers the callback.

**Known limits.** A source that offers only `CFSTR_FILEDESCRIPTOR` /
`CFSTR_FILECONTENTS` (Outlook attachments are the usual example) and no
`CF_HDROP` is still invisible to wry; materialising those virtual files is a
separate patch. A desktop drag that starts too late to be handed over before
the button comes up is abandoned rather than misdirected. And a *folder* dropped
onto a web page depends on that page: Firefox exposes directories through
`webkitGetAsEntry()`, and Seafile's web interface reads only
`dataTransfer.files`, so it cannot traverse an external folder in any browser.
Lyre cannot change what the receiving page asks for.
