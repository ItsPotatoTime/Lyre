# Lyre in V, on Opal

An experimental port of Lyre from Rust + Rune to V + [Opal](https://github.com/cairn/opal),
offered as a starting point rather than a replacement. The Rust build in
`../rune-ui` is untouched and remains the shipping Lyre; everything here is
new code in this folder.

![The V port browsing a folder, preview pane showing an image](screenshot.png)

## Build and run

Opal is consumed as a V module. Clone it and link it into your module
directory (the flow Opal's own contributors use):

```bash
git clone https://github.com/cairn/opal
ln -sfn "$PWD/opal" ~/.vmodules/opal

cd v
v -o lyre-v .          # V 0.5.3
./lyre-v ~/Documents   # or no argument for the home folder
```

On Linux the window opens on Wayland when a compositor is present, and on
X11 with `OPAL_BACKEND=x11`.

## Test

```bash
cd v
v -W -N test . ./fsmodel ./fileops ./preview
```

Four test files, seventeen tests: the three core modules against real
temporary directories (including a FIFO the text preview must refuse to
open), and a headless smoke test that builds the real view tree on Opal's
mock backend, clicks a row, and drives it with the keyboard.

## Layout

| File | What |
| --- | --- |
| `main.v` | The window: toolbar, command bar, rail, listing, preview pane, status bar, key handling |
| `actions.v` | Everything a button or a key does to the window's state |
| `fsmodel/` | Listings, sorting, places and volumes, navigation history, name search |
| `fileops/` | Copy, move, rename, new folder, trash (freedesktop), permanent delete, open-with |
| `preview/` | Type labels, details, image detection, the bounded text preview |

## What works

- Browsing with back / forward / up history, an editable path bar, and the
  native folder picker (portal on Linux) for jumping elsewhere.
- A navigation rail with the XDG places that exist and the mounted volumes
  under `/media`, `/run/media` and `/mnt`.
- Details listing with name / size / date columns, folders first, sortable
  both ways, hidden files behind a toggle.
- Search by name in and below the current folder, accent-insensitive
  (`tari` finds `Țări`), bounded at 500 results.
- Selection (click, Space to toggle, Ctrl+A), focus movement with the
  arrow keys, double-click or Enter to open.
- Copy / cut / paste with a real conflict prompt (Replace, Keep both,
  Skip), rename and new folder in an inline editor bar, delete to the
  freedesktop trash with a proper `.trashinfo`, open with the desktop
  default through `xdg-open`.
- A preview pane: details for anything, the image itself for images, and
  the first lines of a text file.
- The Explorer keys that make sense here: Alt+Left/Right/Up, Backspace,
  Enter, F2, F5, Delete, Ctrl+C/X/V/A, Ctrl+Shift+N, Space, Escape.

## What is not here yet

Tabs, drag and drop (in, out, or OS-level), the watcher that keeps a
listing live, thumbnails in the listing, the grid view, group-by, the
command palette of the Rust build, undo/redo, properties and Open With
dialogs, the updater, themes beyond Opal's default, and every platform but
Linux. The listing is re-read when the window redraws instead of being
streamed and cached, so the Rust build's open-instantly numbers are not
claimed here; large folders work, they are just not the point of this pass.

## Security posture

The port was written with the findings from the 2026-12 security audit of
the Rust build open beside it, and does not reintroduce them:

- Nothing is ever run through a shell. The one external program, the
  opener, is spawned with an argument array.
- The text preview checks with `lstat` that a file is regular before
  opening it, so a FIFO or device cannot block the window, and reads at
  most 8 KB of anything.
- Trashing writes the `.trashinfo` record before the move and removes it
  again if the move fails.
- There is no updater in this port, so there is no manifest to trust.
