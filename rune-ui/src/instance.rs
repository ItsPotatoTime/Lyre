//! One Lyre process at a time: a folder opened while Lyre runs becomes a tab in
//! the window used last instead of a window of its own.
//!
//! Rune's `single_instance` hands a later launch to the running process, but on
//! Windows (and for a plain path on Linux) it passes only links on: a launch
//! that carries a folder reaches the running process as a bare "reopen". So the
//! later launch writes the folder it was asked for into a hand-off file first,
//! then lets Rune deliver the reopen, and the running process reads the files
//! when the reopen arrives (`take_handed`). Linux hands a `file://` URI, which a
//! desktop entry's `%U` passes, to `App::on_open_files` itself, and macOS keeps
//! one process per app and sends folders there too, so neither writes a file.

use std::path::{Path, PathBuf};

/// A hand-off file older than this was left by a launch nobody answered.
const STALE_AFTER: std::time::Duration = std::time::Duration::from_secs(60);

/// Makes this process Lyre's only one. False when another process of the same
/// installation runs: this launch's folder went to it, so `main` returns
/// without opening a window.
pub fn claim() -> bool {
    let id = instance_id();
    let handed = launch_folder().map(|folder| (folder.clone(), write_handoff(&id, &folder)));
    // Nothing in the launch is a link: a folder is read from the hand-off file,
    // and a `file://` URI (Linux) goes to `on_open_files`.
    rune::url_schemes(std::iter::empty::<&str>());
    if !rune::single_instance(&id) {
        return false;
    }
    // This is the first process: the folder is opened from the arguments, as
    // ever. A launch that reached a process while it quit is started again by
    // Rune with the same arguments, so its earlier file goes as well.
    if let Some((folder, written)) = handed {
        if let Some(written) = written {
            let _ = std::fs::remove_file(written);
        }
        sweep(&id, Some(&folder));
    } else {
        sweep(&id, None);
    }
    true
}

/// The folders later launches handed to this process, oldest first.
pub fn take_handed() -> Vec<PathBuf> {
    match handoff_dir() {
        Some(dir) => take_from(&dir, &instance_id()),
        None => Vec::new(),
    }
}

fn take_from(dir: &Path, id: &str) -> Vec<PathBuf> {
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| is_ours(id, &entry.file_name().to_string_lossy()))
        .map(|entry| {
            let at = entry.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
            (at, entry.path())
        })
        .collect();
    files.sort();
    let mut folders = Vec::new();
    for (_, file) in files {
        let read = std::fs::read_to_string(&file);
        let _ = std::fs::remove_file(&file);
        if let Ok(text) = read {
            let path = PathBuf::from(text.trim_end_matches(['\r', '\n']));
            if path.is_dir() {
                folders.push(path);
            }
        }
    }
    folders
}

/// The folder this launch asks for that only a hand-off file can carry.
fn launch_folder() -> Option<String> {
    let arg = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).find(|a| !a.starts_with('-'))?;
    if handed_by_rune(&arg) {
        return None;
    }
    crate::defaultmanager::startup_path()
}

/// Whether Rune itself hands this argument to the running process.
fn handed_by_rune(arg: &str) -> bool {
    cfg!(target_os = "linux") && arg.get(..5).is_some_and(|scheme| scheme.eq_ignore_ascii_case("file:"))
}

/// Lyre's instance name, one per installed copy: a development build and the
/// installed app run side by side rather than handing folders to each other.
fn instance_id() -> String {
    let exe = std::env::current_exe().map(|p| p.to_string_lossy().to_lowercase()).unwrap_or_default();
    format!("lyre-{:016x}", fnv1a(exe.as_bytes()))
}

/// FNV-1a, which gives the same name to the same path in every build.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, b| (hash ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}

fn handoff_dir() -> Option<PathBuf> {
    Some(rune::dirs::AppDirs::new("lyre-rune")?.state().join("handoff"))
}

fn is_ours(id: &str, name: &str) -> bool {
    name.strip_prefix(id).is_some_and(|rest| rest.starts_with('-') && rest.ends_with(".path"))
}

fn write_handoff(id: &str, folder: &str) -> Option<PathBuf> {
    write_to(&handoff_dir()?, id, folder)
}

fn write_to(dir: &Path, id: &str, folder: &str) -> Option<PathBuf> {
    std::fs::create_dir_all(dir).ok()?;
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let file = dir.join(format!("{id}-{}-{nanos}.path", std::process::id()));
    std::fs::write(&file, folder).ok()?;
    Some(file)
}

/// Drop hand-off files nobody will read: stale ones, and those naming the
/// folder this first process opens from its own arguments.
fn sweep(id: &str, opened: Option<&str>) {
    if let Some(dir) = handoff_dir() {
        sweep_in(&dir, id, opened);
    }
}

fn sweep_in(dir: &Path, id: &str, opened: Option<&str>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if !is_ours(id, &entry.file_name().to_string_lossy()) {
            continue;
        }
        let stale = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|at| at.elapsed().ok())
            .is_none_or(|age| age > STALE_AFTER);
        let same = opened.is_some_and(|opened| {
            std::fs::read_to_string(entry.path()).is_ok_and(|text| same_folder(Path::new(text.trim()), Path::new(opened)))
        });
        if stale || same {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Whether two spellings name the same folder.
pub fn same_folder(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_instance_name_is_stable_and_per_install() {
        assert_eq!(fnv1a(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_ne!(fnv1a(b"c:\\program files\\lyre\\lyre.exe"), fnv1a(b"c:\\projects\\lyre\\target\\lyre.exe"));
    }

    #[test]
    fn only_this_installs_handoff_files_are_read() {
        assert!(is_ours("lyre-1", "lyre-1-42-7.path"));
        assert!(!is_ours("lyre-1", "lyre-12-42-7.path"));
        assert!(!is_ours("lyre-1", "lyre-1-42-7.tmp"));
        assert!(!is_ours("lyre-1", "other"));
    }

    #[test]
    fn a_later_launchs_folder_reaches_the_running_process_once() {
        let dir = std::env::temp_dir().join(format!("lyre-handoff-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (a, b) = (dir.join("a"), dir.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let first = write_to(&dir, "lyre-x", &a.to_string_lossy()).unwrap();
        // A file's mtime orders the launches; keep the second one later.
        std::thread::sleep(std::time::Duration::from_millis(20));
        write_to(&dir, "lyre-x", &b.to_string_lossy()).unwrap();
        write_to(&dir, "lyre-other", &b.to_string_lossy()).unwrap();
        assert!(first.exists());
        assert_eq!(take_from(&dir, "lyre-x"), vec![a.clone(), b.clone()], "both, oldest first");
        assert!(take_from(&dir, "lyre-x").is_empty(), "each is read once");
        // Another installation's file is left for it.
        assert_eq!(take_from(&dir, "lyre-other"), vec![b.clone()]);
        // A first process drops a file naming the folder it opens itself.
        write_to(&dir, "lyre-x", &a.to_string_lossy()).unwrap();
        write_to(&dir, "lyre-x", &b.to_string_lossy()).unwrap();
        sweep_in(&dir, "lyre-x", Some(&a.to_string_lossy()));
        assert_eq!(take_from(&dir, "lyre-x"), vec![b.clone()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rune_hands_only_a_linux_file_uri_itself() {
        assert_eq!(handed_by_rune("file:///home/a"), cfg!(target_os = "linux"));
        assert!(!handed_by_rune("/home/a"));
        assert!(!handed_by_rune(r"C:\Users\a"));
    }
}
