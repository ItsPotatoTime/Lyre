//! Lyre's windows in one process: which are open, which was used last, where
//! each one sits on the desktop, and how a tab moves from one to another.
//!
//! Every window runs on the UI thread, so the list lives there. A window's own
//! state is reached through its `AppHandle`, whose updates run in that window's
//! next turn; what they carry that is not `Send` (a tab) waits here under the
//! window's key until then.

use crate::{App, Tab};
use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};

/// The key of the window the process opens first.
pub const FIRST: &str = "main";

struct Win {
    key: String,
    app: rune::AppHandle<App>,
    handle: Option<rune::WindowHandle>,
}

thread_local! {
    /// The open windows, the one used last first.
    static OPEN: RefCell<Vec<Win>> = const { RefCell::new(Vec::new()) };
    /// Tabs on their way into a window: its key, the tab, and the slot of its
    /// strip it lands in.
    static INCOMING: RefCell<Vec<(String, Tab, usize)>> = const { RefCell::new(Vec::new()) };
    /// The window showing where a tab dragged from another would land, and the slot.
    static HOVER: RefCell<Option<(String, usize)>> = const { RefCell::new(None) };
}

static NEXT: AtomicU64 = AtomicU64::new(2);

/// A key no window has had yet.
pub fn next_key() -> String {
    format!("lyre-{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

/// A window was built: it goes last until it is used.
pub fn register(key: &str, app: rune::AppHandle<App>) {
    OPEN.with(|open| {
        let mut open = open.borrow_mut();
        open.retain(|w| w.key != key);
        open.push(Win { key: key.to_string(), app, handle: None });
    });
}

/// The window's native side exists: it can be placed and hit-tested now.
pub fn attach(key: &str, handle: rune::WindowHandle) {
    OPEN.with(|open| {
        if let Some(w) = open.borrow_mut().iter_mut().find(|w| w.key == key) {
            w.handle = Some(handle);
        }
    });
}

pub fn closed(key: &str) {
    OPEN.with(|open| open.borrow_mut().retain(|w| w.key != key));
    INCOMING.with(|incoming| incoming.borrow_mut().retain(|(k, _, _)| k != key));
    HOVER.with(|hover| {
        let mut hover = hover.borrow_mut();
        if hover.as_ref().is_some_and(|(k, _)| k == key) {
            *hover = None;
        }
    });
}

/// The window came to the front: it is the one used last.
pub fn focused(key: &str) {
    OPEN.with(|open| {
        let mut open = open.borrow_mut();
        if let Some(at) = open.iter().position(|w| w.key == key) {
            let w = open.remove(at);
            open.insert(0, w);
        }
    });
}

/// Whether `key` is the window used last, which takes folders opened from
/// outside. A process with no list (headless) has only the one window.
pub fn is_front(key: &str) -> bool {
    OPEN.with(|open| open.borrow().first().is_none_or(|w| w.key == key))
}

fn app_of(key: &str) -> Option<rune::AppHandle<App>> {
    OPEN.with(|open| open.borrow().iter().find(|w| w.key == key).map(|w| w.app.clone()))
}

/// Where the window sits on the desktop, in physical pixels.
pub fn placement(key: &str) -> Option<rune::WindowPlacement> {
    OPEN.with(|open| open.borrow().iter().find(|w| w.key == key)?.handle.as_ref()?.placement())
}

pub fn set_position(key: &str, position: (i32, i32)) {
    if let Some(app) = app_of(key) {
        app.set_position(position);
    }
}

/// The Lyre window under a desktop point other than `except`, front to back by
/// use, and the point in that window's points.
pub fn window_at(point: (i32, i32), except: &str) -> Option<(String, [f32; 2])> {
    let windows: Vec<(String, rune::WindowPlacement)> = OPEN.with(|open| {
        open.borrow()
            .iter()
            .filter(|w| w.key != except)
            .filter_map(|w| Some((w.key.clone(), w.handle.as_ref()?.placement()?)))
            .collect()
    });
    windows.into_iter().find_map(|(key, place)| local_point(&place, point).map(|local| (key, local)))
}

/// `point` in the window's own points, when it lies on the window's content.
pub fn local_point(place: &rune::WindowPlacement, point: (i32, i32)) -> Option<[f32; 2]> {
    if place.minimized {
        return None;
    }
    let (x, y) = place.content_position;
    let (w, h) = place.content_size;
    let inside = point.0 >= x && point.1 >= y && point.0 < x + w as i32 && point.1 < y + h as i32;
    let scale = place.scale.max(0.5) as f32;
    inside.then(|| [(point.0 - x) as f32 / scale, (point.1 - y) as f32 / scale])
}

/// Move `tab` into the window `key`, at `slot` of its strip, and bring that
/// window forward. False when the window is gone.
pub fn hand_tab(key: &str, tab: Tab, slot: usize) -> bool {
    let Some(app) = app_of(key) else { return false };
    INCOMING.with(|incoming| incoming.borrow_mut().push((key.to_string(), tab, slot)));
    app.update(|s: &mut App, _tx: &mut rune::Tx| crate::receive_tabs(s));
    app.focus();
    true
}

/// The tabs handed to the window `key` since it last looked.
pub fn take_incoming(key: &str) -> Vec<(Tab, usize)> {
    INCOMING.with(|incoming| {
        let mut incoming = incoming.borrow_mut();
        let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut *incoming).into_iter().partition(|(k, _, _)| k == key);
        *incoming = rest;
        mine.into_iter().map(|(_, tab, slot)| (tab, slot)).collect()
    })
}

/// Show in window `key` where a tab dragged from another window would land, or
/// in none. Only a change is sent, as the pointer moves on every frame.
pub fn hover(target: Option<(&str, usize)>) {
    let target = target.map(|(key, slot)| (key.to_string(), slot));
    let previous = HOVER.with(|hover| {
        let mut hover = hover.borrow_mut();
        if *hover == target {
            return None;
        }
        Some(std::mem::replace(&mut *hover, target.clone()))
    });
    let Some(previous) = previous else { return };
    if let Some((key, _)) = previous
        && target.as_ref().is_none_or(|(k, _)| *k != key)
        && let Some(app) = app_of(&key)
    {
        app.update(|s: &mut App, _tx: &mut rune::Tx| s.incoming_slot = None);
    }
    if let Some((key, slot)) = target
        && let Some(app) = app_of(&key)
    {
        app.update(move |s: &mut App, _tx: &mut rune::Tx| s.incoming_slot = Some(slot));
    }
}

/// Folders opened from outside go to the window used last.
pub fn open_in_front(folders: Vec<std::path::PathBuf>) {
    let front = OPEN.with(|open| open.borrow().first().map(|w| w.app.clone()));
    if let Some(app) = front {
        app.update(move |s: &mut App, _tx: &mut rune::Tx| crate::open_folder_tabs(s, folders));
    }
}

/// The window `by` saved settings: the others read them again, so a theme or a
/// pin changed in one shows in all, and none writes back what it read before.
pub fn prefs_saved(by: &str) {
    let others: Vec<rune::AppHandle<App>> =
        OPEN.with(|open| open.borrow().iter().filter(|w| w.key != by).map(|w| w.app.clone()).collect());
    for app in others {
        app.update(|s: &mut App, _tx: &mut rune::Tx| crate::reload_prefs(s));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(position: (i32, i32), size: (u32, u32), scale: f64) -> rune::WindowPlacement {
        rune::WindowPlacement { content_position: position, content_size: size, scale, ..Default::default() }
    }

    #[test]
    fn a_desktop_point_maps_into_the_window_under_it() {
        let p = place((100, 50), (800, 600), 2.0);
        assert_eq!(local_point(&p, (100, 50)), Some([0.0, 0.0]));
        assert_eq!(local_point(&p, (300, 130)), Some([100.0, 40.0]));
        assert_eq!(local_point(&p, (900, 50)), None);
        assert_eq!(local_point(&p, (99, 60)), None);
        let minimized = rune::WindowPlacement { minimized: true, ..p };
        assert_eq!(local_point(&minimized, (300, 130)), None);
    }

    #[test]
    fn keys_are_never_reused() {
        let a = next_key();
        let b = next_key();
        assert_ne!(a, b);
        assert_ne!(a, FIRST);
    }
}
