//! Set a picture as the desktop wallpaper, the way Explorer's "Set as desktop
//! background" does. Each platform has its own switch: a system parameter on
//! Windows, System Events on macOS, and the desktop's own setting on Linux.

use std::path::Path;

/// The picture formats every platform's wallpaper accepts. Vector and icon
/// files are pictures too, but no desktop draws them as a background.
pub fn can_set(path: &str) -> bool {
    let ext = Path::new(path)
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "bmp" | "gif" | "webp")
}

pub fn set(path: &Path) -> Result<(), String> {
    // The desktop keeps the path, not the picture, so a relative one would be
    // read against whatever folder the desktop happens to be in.
    let path = std::fs::canonicalize(path).map_err(|e| format!("Could not open the picture: {e}"))?;
    platform::set(&path)
}

#[cfg(target_os = "windows")]
mod platform {
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    const SPI_SETDESKWALLPAPER: u32 = 0x0014;
    const SPIF_UPDATEINIFILE: u32 = 0x01;
    const SPIF_SENDCHANGE: u32 = 0x02;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn SystemParametersInfoW(action: u32, param: u32, value: *mut u16, flags: u32) -> i32;
    }

    pub fn set(path: &Path) -> Result<(), String> {
        // canonicalize gives a `\\?\` path, which the wallpaper setting stores
        // as typed and then cannot load at the next sign-in.
        let text = path.as_os_str().to_string_lossy();
        let plain = text.strip_prefix(r"\\?\UNC\").map(|rest| format!(r"\\{rest}"));
        let plain = plain.unwrap_or_else(|| text.strip_prefix(r"\\?\").unwrap_or(&text).to_string());
        let mut wide: Vec<u16> = std::ffi::OsStr::new(&plain).encode_wide().chain(Some(0)).collect();
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_SETDESKWALLPAPER,
                0,
                wide.as_mut_ptr(),
                SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
            )
        };
        if ok != 0 {
            Ok(())
        } else {
            Err(format!("Windows could not use that picture as the wallpaper: {}", std::io::Error::last_os_error()))
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::path::Path;
    use std::process::Command;

    pub fn set(path: &Path) -> Result<(), String> {
        // The path goes in as an argument, never into the script text, so no
        // name can break out of the quoting.
        let status = Command::new("osascript")
            .args([
                "-e",
                "on run argv",
                "-e",
                "tell application \"System Events\" to tell every desktop to set picture to (POSIX file (item 1 of argv))",
                "-e",
                "end run",
            ])
            .arg(path)
            .status()
            .map_err(|e| format!("Could not set the wallpaper: {e}"))?;
        if status.success() {
            Ok(())
        } else {
            Err("macOS could not use that picture as the wallpaper.".into())
        }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod platform {
    use std::path::Path;
    use std::process::Command;

    /// Which desktop is running, by the families that share one setting.
    #[derive(Debug, PartialEq)]
    pub(super) enum Desktop {
        Kde,
        Xfce,
        Cinnamon,
        Mate,
        /// GNOME, and the desktops built on its settings (Unity, Budgie, Pantheon).
        Gnome,
    }

    pub(super) fn desktop(current: &str) -> Option<Desktop> {
        let names: Vec<String> = current.split(':').map(|n| n.trim().to_ascii_lowercase()).collect();
        let has = |want: &str| names.iter().any(|n| n == want);
        if has("kde") {
            Some(Desktop::Kde)
        } else if has("xfce") {
            Some(Desktop::Xfce)
        } else if has("x-cinnamon") || has("cinnamon") {
            Some(Desktop::Cinnamon)
        } else if has("mate") {
            Some(Desktop::Mate)
        } else if has("gnome") || has("unity") || has("budgie") || has("pantheon") {
            Some(Desktop::Gnome)
        } else {
            None
        }
    }

    fn run(program: &str, args: &[&str]) -> Result<(), String> {
        let status = Command::new(program)
            .args(args)
            .status()
            .map_err(|e| format!("Could not run {program}: {e}"))?;
        if status.success() { Ok(()) } else { Err(format!("{program} could not set the wallpaper.")) }
    }

    fn gsettings(schema: &str, key: &str, value: &str) -> Result<(), String> {
        run("gsettings", &["set", schema, key, value])
    }

    pub fn set(path: &Path) -> Result<(), String> {
        let file = path.to_str().ok_or("That picture's path cannot be handed to the desktop.")?;
        let uri = file_uri(file);
        let current = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        match desktop(&current) {
            Some(Desktop::Kde) => run("plasma-apply-wallpaperimage", &[file]),
            Some(Desktop::Xfce) => set_xfce(file),
            Some(Desktop::Cinnamon) => gsettings("org.cinnamon.desktop.background", "picture-uri", &uri),
            Some(Desktop::Mate) => gsettings("org.mate.background", "picture-filename", file),
            Some(Desktop::Gnome) | None => {
                gsettings("org.gnome.desktop.background", "picture-uri", &uri)?;
                // GNOME 42 and later draw a separate picture in dark style. An
                // older GNOME has no such key, and the light one is enough there.
                let _ = gsettings("org.gnome.desktop.background", "picture-uri-dark", &uri);
                Ok(())
            }
        }
    }

    /// XFCE keeps one wallpaper per monitor and workspace, under properties
    /// named after them, so every one already there is set.
    fn set_xfce(file: &str) -> Result<(), String> {
        let out = Command::new("xfconf-query")
            .args(["-c", "xfce4-desktop", "-l"])
            .output()
            .map_err(|e| format!("Could not run xfconf-query: {e}"))?;
        let listing = String::from_utf8_lossy(&out.stdout);
        let props: Vec<&str> = listing.lines().filter(|l| l.ends_with("/last-image")).collect();
        if props.is_empty() {
            return Err("XFCE has no wallpaper setting to change.".into());
        }
        for prop in props {
            run("xfconf-query", &["-c", "xfce4-desktop", "-p", prop, "-s", file])?;
        }
        Ok(())
    }

    /// A `file://` URI, with every byte outside the unreserved set escaped so a
    /// space or `#` in a name still names the same file.
    pub(super) fn file_uri(path: &str) -> String {
        let mut out = String::from("file://");
        for b in path.bytes() {
            if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
                out.push(b as char);
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_raster_pictures_can_be_set() {
        assert!(can_set("C:/pics/a.PNG"));
        assert!(can_set("/home/x/b.jpeg"));
        assert!(can_set("c.webp"));
        assert!(!can_set("logo.svg"));
        assert!(!can_set("app.ico"));
        assert!(!can_set("notes.txt"));
        assert!(!can_set("noextension"));
    }

    #[test]
    fn a_missing_picture_is_refused() {
        let missing = std::env::temp_dir().join("lyre-wallpaper-missing-7f3a.png");
        assert!(set(&missing).is_err());
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn linux_desktops_and_uris() {
        use platform::{Desktop, desktop, file_uri};
        assert_eq!(desktop("KDE"), Some(Desktop::Kde));
        assert_eq!(desktop("ubuntu:GNOME"), Some(Desktop::Gnome));
        assert_eq!(desktop("X-Cinnamon"), Some(Desktop::Cinnamon));
        assert_eq!(desktop("XFCE"), Some(Desktop::Xfce));
        assert_eq!(desktop("MATE"), Some(Desktop::Mate));
        assert_eq!(desktop(""), None);
        assert_eq!(file_uri("/home/a b/#1.png"), "file:///home/a%20b/%231.png");
    }
}
