//! Win+E, taken from Explorer while Lyre is the folder handler.
//!
//! The shell does not route Win+E through a verb. Measured on Windows 11 25H2,
//! the key spawns `"C:\Windows\explorer.exe" ::{52205FD8-5DFB-447D-801A-
//! D0B52F2E83E1}` by full path, so no registry key catches it. What can be
//! caught is the keystroke: a low level keyboard hook sees it before the shell
//! does and can swallow it. rustyfiles does the same, for the same reason.
//!
//! The hook lives in a helper process (`--win-e-helper`) with no window that
//! shows. A low level hook is not reliably called while a window of the process
//! that installed it has the foreground, which the old Tauri app measured: the
//! window's own hook saw zero events for the press a helper saw. Every Lyre
//! window starts the helper; a named mutex keeps it to one. The helper stops
//! once no Lyre window is left, unless "Take Win+E even with Lyre closed" is on:
//! then a logon entry starts it with the session (`--win-e-agent`) and it stays.
//!
//! What the callback may do is narrow. It is delivered through the hook
//! thread's queue and the system skips a hook that answers slowly, so the
//! callback reads atomics, decides, and posts the slow part (the log line, the
//! new window) to a worker thread.
//!
//! Four details are taken from rustyfiles' key layer:
//!
//! - A taken press is masked: one key no keyboard has (0xE8) is sent while the
//!   Windows key is down. Without it the shell sees the Windows key go down and
//!   up with nothing between, and opens Start on the release.
//! - The release and the repeats of a taken `E` are swallowed too, so the
//!   program in front never sees half a key.
//! - Injected keys are never taken, the mask included.
//! - Whether the Windows key is down is asked of the keyboard when `E` is
//!   pressed. A key-up the hook never saw (Win+L locks the session before the
//!   release arrives) would otherwise leave every later `e` taken.
//!
//! Each press, and each press declined, writes one line to
//! `%LOCALAPPDATA%\Lyre\hotkey.log`, which is what makes "Win+E still opens
//! Explorer" answerable without a debugger.

/// The virtual key of `E`.
#[cfg(any(windows, test))]
const VK_E: u32 = 0x45;
#[cfg(any(windows, test))]
const VK_LWIN: u32 = 0x5B;
#[cfg(any(windows, test))]
const VK_RWIN: u32 = 0x5C;

/// What the hook does with one key event.
#[cfg(any(windows, test))]
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    /// Not ours: the system and the program in front get it.
    Pass,
    /// Swallowed. `open` on the press that opens a window, `mask` when the mask
    /// key has to go out for this hold of the Windows key.
    Take { open: bool, mask: bool },
    /// Win+E that is left to the shell, with the reason for the log.
    Decline(&'static str),
}

/// One key event, as the hook is handed it.
#[cfg(any(windows, test))]
struct Event {
    vk: u32,
    down: bool,
    injected: bool,
    /// Shift, Ctrl or Alt is held: Win+Shift+E and the like belong to others.
    other_modifier: bool,
}

/// What the hook remembers between events.
#[cfg(any(windows, test))]
#[derive(Default)]
struct Keys {
    /// An `E` press was taken and its release has not come yet.
    taken_e: bool,
    /// The mask key already went out for this hold of the Windows key.
    masked: bool,
}

#[cfg(any(windows, test))]
impl Keys {
    /// Decides one event. `active` says whether Lyre is the folder handler,
    /// `win_now` asks the keyboard whether a Windows key is down; it is asked
    /// only for a press of `E`.
    fn feed(&mut self, event: &Event, active: bool, win_now: impl FnOnce() -> bool) -> Verdict {
        if event.injected {
            return Verdict::Pass;
        }
        if event.vk == VK_LWIN || event.vk == VK_RWIN {
            if !event.down {
                self.masked = false;
            }
            return Verdict::Pass;
        }
        if event.vk != VK_E {
            return Verdict::Pass;
        }
        if !event.down {
            if std::mem::take(&mut self.taken_e) {
                return Verdict::Take { open: false, mask: false };
            }
            return Verdict::Pass;
        }
        if self.taken_e {
            // A repeat of the held key: one window per press.
            return Verdict::Take { open: false, mask: false };
        }
        if !win_now() {
            // Plain typing. A Windows key-up the hook never saw ends here too.
            self.masked = false;
            return Verdict::Pass;
        }
        if event.other_modifier {
            return Verdict::Decline("another modifier is down");
        }
        if !active {
            return Verdict::Decline("Lyre is not the folder handler");
        }
        self.taken_e = true;
        let mask = !std::mem::replace(&mut self.masked, true);
        Verdict::Take { open: true, mask }
    }
}

/// The logon entry's command for the executable at `exe`.
#[cfg(any(windows, test))]
fn logon_command(exe: &str) -> String {
    format!("\"{exe}\" --win-e-agent")
}

/// Whether the logon entry names another executable than `wanted`. An entry
/// written by a development build keeps pointing at it after the installed app
/// is in use, and that build starts at logon with a console.
#[cfg(any(windows, test))]
fn entry_is_stale(stored: &str, wanted: &str) -> bool {
    !stored.trim().eq_ignore_ascii_case(wanted)
}

/// Whether this launch is the helper, from the command line.
fn helper_requested(args: impl IntoIterator<Item = String>) -> bool {
    args.into_iter().any(|arg| arg == "--win-e-helper" || arg == "--win-e-agent")
}

/// Whether the helper should keep running: there is a window to serve, or the
/// person asked for Win+E with Lyre closed. Two misses in a row stop it, so one
/// failed read does not hand the key back to Explorer.
#[cfg(any(windows, test))]
fn still_wanted(misses: &mut u32, window_open: bool, agent_on: bool) -> bool {
    if window_open || agent_on {
        *misses = 0;
        return true;
    }
    *misses += 1;
    *misses < 2
}

/// True when this process was started as the Win+E helper. It then runs the
/// helper and exits without returning on Windows; elsewhere it does nothing.
pub fn run_helper_if_asked() -> bool {
    if !helper_requested(std::env::args()) {
        return false;
    }
    #[cfg(windows)]
    platform::run_helper();
    true
}

/// Called by each window process: marks it as open and makes sure the helper
/// runs. Nothing on other platforms, which have no Win+E.
pub fn install() {
    #[cfg(windows)]
    platform::install();
}

/// Whether Win+E is taken with every Lyre window closed.
pub fn agent_enabled() -> bool {
    #[cfg(windows)]
    {
        platform::agent_enabled()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Turns "Win+E even with Lyre closed" on or off and answers the new state.
/// Turning it on writes the logon entry and starts the agent now; turning it
/// off removes the entry, and a running helper stops by itself once no window
/// is left.
pub fn set_agent(enabled: bool) -> Result<bool, String> {
    #[cfg(windows)]
    {
        platform::set_agent(enabled)
    }
    #[cfg(not(windows))]
    {
        let _ = enabled;
        Err("Win+E exists only on Windows.".into())
    }
}

#[cfg(windows)]
mod platform {
    use super::{Event, Keys, Verdict, VK_LWIN, VK_RWIN};
    use std::ffi::c_void;
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::sync::{Mutex, OnceLock};
    use std::time::Duration;

    /// Where a per-user logon entry lives.
    const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    /// The entry; the old Tauri app used the same name and switch.
    const RUN_NAME: &str = "LyreWinE";
    /// Held by every window process for as long as it runs.
    const WINDOW_MUTEX: &str = r"Local\Lyre.WinE.window";
    /// Held by the one helper.
    const HELPER_MUTEX: &str = r"Local\Lyre.WinE.helper";
    /// The helper's hidden window class. The installer closes the helper
    /// through it, so the executable is free to be replaced.
    const HELPER_CLASS: &str = "LyreWinE";

    const WH_KEYBOARD_LL: i32 = 13;
    const WM_KEYDOWN: usize = 0x0100;
    const WM_KEYUP: usize = 0x0101;
    const WM_SYSKEYDOWN: usize = 0x0104;
    const WM_SYSKEYUP: usize = 0x0105;
    const WM_CLOSE: u32 = 0x0010;
    const WM_TIMER: u32 = 0x0113;
    const VK_SHIFT: i32 = 0x10;
    const VK_CONTROL: i32 = 0x11;
    const VK_MENU: i32 = 0x12;
    /// Unassigned on every keyboard; rustyfiles masks with the same key.
    const VK_MASK: u16 = 0xE8;
    const LLKHF_INJECTED: u32 = 0x10;
    const LLKHF_ALTDOWN: u32 = 0x20;
    const INPUT_KEYBOARD: u32 = 1;
    const KEYEVENTF_KEYUP: u32 = 0x0002;
    const ERROR_ALREADY_EXISTS: u32 = 183;
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const SW_SHOWNORMAL: i32 = 1;
    /// `AllowSetForegroundWindow` for any process.
    const ASFW_ANY: u32 = u32::MAX;
    const REG_SZ: u32 = 1;
    const RRF_RT_REG_SZ: u32 = 0x0000_0002;
    const KEY_SET_VALUE: u32 = 0x0002;
    const ERROR_SUCCESS: i32 = 0;
    const ERROR_FILE_NOT_FOUND: i32 = 2;
    /// Keeps the diagnostic file from growing without limit.
    const LOG_LIMIT: u64 = 128 * 1024;
    /// How often the hook thread writes that it is alive and counting.
    const HEARTBEAT_MS: u32 = 300_000;

    #[cfg(target_pointer_width = "64")]
    const HKEY_CURRENT_USER: usize = 0xFFFF_FFFF_8000_0001;
    #[cfg(target_pointer_width = "32")]
    const HKEY_CURRENT_USER: usize = 0x8000_0001;

    /// `KBDLLHOOKSTRUCT`.
    // The layout Windows reads or writes; not every field is read here.
    #[allow(dead_code)]
    #[repr(C)]
    struct KbdLlHookStruct {
        vk_code: u32,
        scan_code: u32,
        flags: u32,
        time: u32,
        extra_info: usize,
    }

    // The layout Windows reads or writes; not every field is read here.
    #[allow(dead_code)]
    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }

    /// `MSG`.
    // The layout Windows reads or writes; not every field is read here.
    #[allow(dead_code)]
    #[repr(C)]
    struct Msg {
        window: isize,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        point: Point,
        private: u32,
    }

    /// `KEYBDINPUT`.
    // The layout Windows reads or writes; not every field is read here.
    #[allow(dead_code)]
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct KeybdInput {
        vk: u16,
        scan: u16,
        flags: u32,
        time: u32,
        extra_info: usize,
    }

    /// `MOUSEINPUT`, only for the union's size: an `INPUT` is as large as its
    /// largest member, and `SendInput` checks the size it is told.
    #[allow(dead_code)]
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct MouseInput {
        dx: i32,
        dy: i32,
        mouse_data: u32,
        flags: u32,
        time: u32,
        extra_info: usize,
    }

    // The layout Windows reads or writes; not every field is read here.
    #[allow(dead_code)]
    #[repr(C)]
    #[derive(Clone, Copy)]
    union InputUnion {
        keyboard: KeybdInput,
        mouse: MouseInput,
    }

    /// `INPUT`.
    // The layout Windows reads or writes; not every field is read here.
    #[allow(dead_code)]
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Input {
        kind: u32,
        data: InputUnion,
    }

    /// `WNDCLASSW`.
    // The layout Windows reads or writes; not every field is read here.
    #[allow(dead_code)]
    #[repr(C)]
    struct WndClassW {
        style: u32,
        proc: WndProc,
        class_extra: i32,
        window_extra: i32,
        instance: *mut c_void,
        icon: isize,
        cursor: isize,
        background: isize,
        menu_name: *const u16,
        class_name: *const u16,
    }

    type HookProc = unsafe extern "system" fn(i32, usize, isize) -> isize;
    type WndProc = unsafe extern "system" fn(isize, u32, usize, isize) -> isize;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn SetWindowsHookExW(id_hook: i32, proc: Option<HookProc>, module: isize, thread_id: u32) -> isize;
        fn CallNextHookEx(hook: isize, code: i32, wparam: usize, lparam: isize) -> isize;
        fn GetAsyncKeyState(key: i32) -> i16;
        fn GetMessageW(msg: *mut Msg, window: isize, min: u32, max: u32) -> i32;
        fn DispatchMessageW(msg: *const Msg) -> isize;
        fn SetTimer(window: isize, id: usize, elapse: u32, proc: *const c_void) -> usize;
        fn SendInput(count: u32, inputs: *const Input, size: i32) -> u32;
        fn AllowSetForegroundWindow(process: u32) -> i32;
        fn RegisterClassW(class: *const WndClassW) -> u16;
        fn CreateWindowExW(
            ex_style: u32,
            class: *const u16,
            title: *const u16,
            style: u32,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            parent: isize,
            menu: isize,
            instance: *mut c_void,
            param: *mut c_void,
        ) -> isize;
        fn DefWindowProcW(window: isize, message: u32, wparam: usize, lparam: isize) -> isize;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> *mut c_void;
        fn CreateMutexW(attributes: *const c_void, owner: i32, name: *const u16) -> isize;
        fn OpenMutexW(access: u32, inherit: i32, name: *const u16) -> isize;
        fn CloseHandle(handle: usize) -> i32;
        fn GetLastError() -> u32;
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(
            window: isize,
            operation: *const u16,
            file: *const u16,
            parameters: *const u16,
            directory: *const u16,
            show: i32,
        ) -> isize;
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegGetValueW(key: usize, sub_key: *const u16, value: *const u16, flags: u32, kind: *mut u32, data: *mut c_void, len: *mut u32) -> i32;
        fn RegOpenKeyExW(key: usize, sub_key: *const u16, options: u32, access: u32, result: *mut usize) -> i32;
        fn RegSetValueExW(key: usize, name: *const u16, reserved: u32, kind: u32, data: *const u8, len: u32) -> i32;
        fn RegDeleteValueW(key: usize, name: *const u16) -> i32;
        fn RegCloseKey(key: usize) -> i32;
    }

    /// What the callback decided, for the worker to act on.
    enum Work {
        Taken,
        Declined(&'static str),
        MaskRefused,
    }

    /// Whether Lyre is the folder handler, refreshed off the hook thread so the
    /// callback never reads the registry.
    static ACTIVE: AtomicBool = AtomicBool::new(false);
    /// How many key events the hook has been handed: zero means it is not
    /// being consulted at all.
    static EVENTS: AtomicU64 = AtomicU64::new(0);
    static KEYS: Mutex<Keys> = Mutex::new(Keys { taken_e: false, masked: false });
    static WORK: OnceLock<Sender<Work>> = OnceLock::new();
    static INSTALLED: AtomicBool = AtomicBool::new(false);

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn key_down(key: i32) -> bool {
        // The high bit is set while the key is held.
        unsafe { GetAsyncKeyState(key) as u16 & 0x8000 != 0 }
    }

    fn log_path() -> Option<PathBuf> {
        let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
        Some(base.join("Lyre").join("hotkey.log"))
    }

    /// One line per event worth explaining. Best effort, and never called from
    /// the hook callback.
    fn log(line: &str) {
        let Some(path) = log_path() else { return };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if std::fs::metadata(&path).map(|meta| meta.len() > LOG_LIMIT).unwrap_or(false) {
            let _ = std::fs::remove_file(&path);
        }
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|elapsed| elapsed.as_secs()).unwrap_or(0);
            // One write per line, so two processes cannot interleave a line.
            let _ = file.write_all(format!("[{stamp}] {line} (pid {})\n", std::process::id()).as_bytes());
        }
    }

    fn post(work: Work) {
        if let Some(sender) = WORK.get() {
            let _ = sender.send(work);
        }
    }

    /// Sends the mask key, down and up. False when the system refused it, which
    /// a window of a higher integrity level in front can do.
    fn send_mask() -> bool {
        let key = |flags: u32| Input {
            kind: INPUT_KEYBOARD,
            data: InputUnion { keyboard: KeybdInput { vk: VK_MASK, scan: 0, flags, time: 0, extra_info: 0 } },
        };
        let inputs = [key(0), key(KEYEVENTF_KEYUP)];
        let sent = unsafe { SendInput(inputs.len() as u32, inputs.as_ptr(), std::mem::size_of::<Input>() as i32) };
        sent as usize == inputs.len()
    }

    unsafe extern "system" fn keyboard_proc(code: i32, wparam: usize, lparam: isize) -> isize {
        EVENTS.fetch_add(1, Ordering::Relaxed);
        if code >= 0 && lparam != 0 {
            // SAFETY: for a WH_KEYBOARD_LL hook with code >= 0, lparam points to a KBDLLHOOKSTRUCT.
            let raw = unsafe { &*(lparam as *const KbdLlHookStruct) };
            let down = wparam == WM_KEYDOWN || wparam == WM_SYSKEYDOWN;
            let up = wparam == WM_KEYUP || wparam == WM_SYSKEYUP;
            if down || up {
                let event = Event {
                    vk: raw.vk_code,
                    down,
                    injected: raw.flags & LLKHF_INJECTED != 0,
                    other_modifier: key_down(VK_SHIFT) || key_down(VK_CONTROL) || key_down(VK_MENU) || raw.flags & LLKHF_ALTDOWN != 0,
                };
                let verdict = match KEYS.lock() {
                    Ok(mut keys) => keys.feed(&event, ACTIVE.load(Ordering::Relaxed), || key_down(VK_LWIN as i32) || key_down(VK_RWIN as i32)),
                    Err(_) => Verdict::Pass,
                };
                match verdict {
                    Verdict::Pass => {}
                    Verdict::Decline(why) => post(Work::Declined(why)),
                    Verdict::Take { open, mask } => {
                        // The mask goes out before the Windows key is released,
                        // so the shell never opens Start for this hold.
                        if mask && !send_mask() {
                            post(Work::MaskRefused);
                        }
                        if open {
                            post(Work::Taken);
                        }
                        return 1;
                    }
                }
            }
        }
        unsafe { CallNextHookEx(0, code, wparam, lparam) }
    }

    unsafe extern "system" fn helper_window_proc(window: isize, message: u32, wparam: usize, lparam: isize) -> isize {
        if message == WM_CLOSE {
            log("asked to close (an install or uninstall); the win+e helper is stopping");
            std::process::exit(0);
        }
        unsafe { DefWindowProcW(window, message, wparam, lparam) }
    }

    /// A window the installer can find by class and close. Never shown.
    fn helper_window() {
        let class = wide(HELPER_CLASS);
        let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
        let description = WndClassW {
            style: 0,
            proc: helper_window_proc,
            class_extra: 0,
            window_extra: 0,
            instance,
            icon: 0,
            cursor: 0,
            background: 0,
            menu_name: std::ptr::null(),
            class_name: class.as_ptr(),
        };
        unsafe { RegisterClassW(&description) };
        let window = unsafe { CreateWindowExW(0, class.as_ptr(), class.as_ptr(), 0, 0, 0, 0, 0, 0, 0, instance, std::ptr::null_mut()) };
        if window == 0 {
            log(&format!("could not create the helper window (error {})", unsafe { GetLastError() }));
        }
    }

    fn mutex_exists(name: &str) -> bool {
        let name = wide(name);
        let handle = unsafe { OpenMutexW(SYNCHRONIZE, 0, name.as_ptr()) };
        if handle == 0 {
            return false;
        }
        unsafe { CloseHandle(handle as usize) };
        true
    }

    /// Starts a copy of this application through the shell, which gives it a
    /// normal show state instead of the launcher's.
    fn launch(argument: Option<&str>) -> bool {
        let Ok(exe) = std::env::current_exe() else { return false };
        let file = wide(&exe.to_string_lossy());
        let parameters = argument.map(wide);
        let started = unsafe {
            ShellExecuteW(
                0,
                std::ptr::null(),
                file.as_ptr(),
                parameters.as_ref().map_or(std::ptr::null(), |params| params.as_ptr()),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        // ShellExecuteW answers above 32 on success.
        started > 32
    }

    /// Opens a Lyre window for a taken press.
    fn open_window() {
        // The new window is started by a process that is not in front, and
        // Windows would show it behind the window that had the keyboard
        // (rustyfiles issue 367). The grant lets it come forward; it is refused
        // when this process has no right to give, which the log says.
        let granted = unsafe { AllowSetForegroundWindow(ASFW_ANY) } != 0;
        if launch(None) {
            log(if granted { "opened a window" } else { "opened a window (the foreground grant was refused)" });
        } else {
            log("the shell would not start a window");
        }
    }

    /// Everything the callback may not do, done after it has returned.
    fn drain(work: Receiver<Work>) {
        for item in work {
            match item {
                Work::Taken => {
                    log(&format!("win+e taken ({} key events seen)", EVENTS.load(Ordering::Relaxed)));
                    open_window();
                }
                Work::Declined(why) => log(&format!("win+e left to Explorer: {why}")),
                Work::MaskRefused => log("the mask key was refused; Start may open on the Windows key's release"),
            }
        }
    }

    /// Keeps the handler flag current for the callback.
    fn watch_handler() {
        loop {
            let active = crate::defaultmanager::is_current_handler();
            if ACTIVE.swap(active, Ordering::Relaxed) != active {
                log(if active { "Lyre is the folder handler; win+e is taken" } else { "Lyre is not the folder handler; win+e is left alone" });
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    fn hook_thread() {
        helper_window();
        // A failure is not permanent: the desktop can be mid-switch at logon.
        loop {
            let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), GetModuleHandleW(std::ptr::null()) as isize, 0) };
            if hook != 0 {
                log("keyboard hook installed");
                break;
            }
            log(&format!("could not install the keyboard hook (error {})", unsafe { GetLastError() }));
            std::thread::sleep(Duration::from_secs(5));
        }
        // Without a heartbeat, a hook that was dropped and one that is never
        // called look the same in the log.
        unsafe { SetTimer(0, 0, HEARTBEAT_MS, std::ptr::null()) };
        let mut message = Msg { window: 0, message: 0, wparam: 0, lparam: 0, time: 0, point: Point { x: 0, y: 0 }, private: 0 };
        loop {
            // The hook is called while this thread waits here.
            let result = unsafe { GetMessageW(&mut message, 0, 0, 0) };
            if result <= 0 {
                log(&format!("hook thread stopped pumping (result {result})"));
                std::process::exit(0);
            }
            if message.message == WM_TIMER && message.window == 0 {
                log(&format!("hook thread alive, {} key events seen", EVENTS.load(Ordering::Relaxed)));
                continue;
            }
            unsafe { DispatchMessageW(&message) };
        }
    }

    /// The helper: owns the key, never shows a window. Returns only if another
    /// helper already runs.
    pub fn run_helper() {
        let name = wide(HELPER_MUTEX);
        let owner = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        if owner == 0 || unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            return;
        }
        // `owner` is held until the process ends.
        let (sender, receiver) = mpsc::channel();
        let _ = WORK.set(sender);
        let _ = std::thread::Builder::new().name("win-e-worker".into()).spawn(move || drain(receiver));
        let _ = std::thread::Builder::new().name("win-e-handler".into()).spawn(watch_handler);
        if std::thread::Builder::new().name("win-e".into()).spawn(hook_thread).is_err() {
            log("could not start the hook thread");
            return;
        }
        // Lives while a window is open or the agent is wanted.
        let mut misses = 0;
        loop {
            std::thread::sleep(Duration::from_secs(5));
            if !super::still_wanted(&mut misses, mutex_exists(WINDOW_MUTEX), agent_enabled()) {
                log("no Lyre window left and Win+E with Lyre closed is off; the win+e helper is stopping");
                std::process::exit(0);
            }
        }
    }

    pub fn install() {
        if INSTALLED.swap(true, Ordering::Relaxed) {
            return;
        }
        // Held for the life of this window process; leaked on purpose.
        let name = wide(WINDOW_MUTEX);
        unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        // Off the UI thread: starting a process is slow enough to feel. The
        // check repeats, so a helper that was closed or killed comes back.
        let _ = std::thread::Builder::new().name("win-e-keeper".into()).spawn(|| {
            // The installed app owns the logon entry: one left by a development
            // build is pointed back here. Development builds leave it alone.
            if !cfg!(debug_assertions) {
                repoint_entry();
            }
            loop {
                if !mutex_exists(HELPER_MUTEX) {
                    let mode = if agent_enabled() { "--win-e-agent" } else { "--win-e-helper" };
                    if !launch(Some(mode)) {
                        log("the shell would not start the win+e helper");
                    }
                }
                std::thread::sleep(Duration::from_secs(10));
            }
        });
    }

    pub fn agent_enabled() -> bool {
        let sub_key = wide(RUN_SUBKEY);
        let name = wide(RUN_NAME);
        let mut len = 0u32;
        let asked = unsafe {
            RegGetValueW(HKEY_CURRENT_USER, sub_key.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), std::ptr::null_mut(), &mut len)
        };
        asked == ERROR_SUCCESS
    }

    /// The logon entry's command, when there is one.
    fn stored_entry() -> Option<String> {
        let sub_key = wide(RUN_SUBKEY);
        let name = wide(RUN_NAME);
        let mut len = 0u32;
        let sized = unsafe {
            RegGetValueW(HKEY_CURRENT_USER, sub_key.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), std::ptr::null_mut(), &mut len)
        };
        if sized != ERROR_SUCCESS {
            return None;
        }
        let mut buffer = vec![0u16; (len as usize).div_ceil(2)];
        let read = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                sub_key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buffer.as_mut_ptr() as *mut c_void,
                &mut len,
            )
        };
        if read != ERROR_SUCCESS {
            return None;
        }
        let end = buffer.iter().position(|&unit| unit == 0).unwrap_or(buffer.len());
        Some(String::from_utf16_lossy(&buffer[..end]))
    }

    /// Rewrites a logon entry that names another executable, so it starts this one.
    fn repoint_entry() {
        let Some(stored) = stored_entry() else { return };
        let Ok(exe) = std::env::current_exe() else { return };
        if !super::entry_is_stale(&stored, &super::logon_command(&exe.display().to_string())) {
            return;
        }
        match set_agent(true) {
            Ok(_) => log(&format!("the logon entry started {stored}; it now starts this copy")),
            Err(err) => log(&format!("could not point the logon entry at this copy: {err}")),
        }
    }

    pub fn set_agent(enabled: bool) -> Result<bool, String> {
        let sub_key = wide(RUN_SUBKEY);
        let name = wide(RUN_NAME);
        let mut key = 0usize;
        let opened = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sub_key.as_ptr(), 0, KEY_SET_VALUE, &mut key) };
        if opened != ERROR_SUCCESS {
            return Err(format!("Could not open the logon entries (error {opened})."));
        }
        let result = if enabled {
            match std::env::current_exe() {
                Ok(exe) => {
                    let value = wide(&super::logon_command(&exe.display().to_string()));
                    let written = unsafe { RegSetValueExW(key, name.as_ptr(), 0, REG_SZ, value.as_ptr() as *const u8, (value.len() * 2) as u32) };
                    if written == ERROR_SUCCESS { Ok(()) } else { Err(format!("Could not write the logon entry (error {written}).")) }
                }
                Err(err) => Err(format!("Could not locate this application: {err}")),
            }
        } else {
            let deleted = unsafe { RegDeleteValueW(key, name.as_ptr()) };
            if deleted == ERROR_SUCCESS || deleted == ERROR_FILE_NOT_FOUND { Ok(()) } else { Err(format!("Could not remove the logon entry (error {deleted}).")) }
        };
        unsafe { RegCloseKey(key) };
        result?;
        // A helper already running keeps going on its own reading of the entry;
        // with none, the agent starts now rather than at the next sign-in.
        if enabled && !mutex_exists(HELPER_MUTEX) && !launch(Some("--win-e-agent")) {
            log("the shell would not start the win+e agent");
        }
        Ok(agent_enabled())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(vk: u32, down: bool) -> Event {
        Event { vk, down, injected: false, other_modifier: false }
    }

    #[test]
    fn win_e_is_taken_once_with_its_repeats_and_release_and_masked_once() {
        let mut keys = Keys::default();
        assert_eq!(keys.feed(&key(VK_LWIN, true), true, || true), Verdict::Pass);
        assert_eq!(keys.feed(&key(VK_E, true), true, || true), Verdict::Take { open: true, mask: true });
        // Held: the repeats are swallowed without another window.
        assert_eq!(keys.feed(&key(VK_E, true), true, || true), Verdict::Take { open: false, mask: false });
        // The release of the taken key is swallowed too.
        assert_eq!(keys.feed(&key(VK_E, false), true, || true), Verdict::Take { open: false, mask: false });
        // A second press in the same hold opens another window, with no second mask.
        assert_eq!(keys.feed(&key(VK_E, true), true, || true), Verdict::Take { open: true, mask: false });
        assert_eq!(keys.feed(&key(VK_E, false), true, || true), Verdict::Take { open: false, mask: false });
        assert_eq!(keys.feed(&key(VK_LWIN, false), true, || false), Verdict::Pass);
        // A new hold of the Windows key is masked again.
        assert_eq!(keys.feed(&key(VK_RWIN, true), true, || true), Verdict::Pass);
        assert_eq!(keys.feed(&key(VK_E, true), true, || true), Verdict::Take { open: true, mask: true });
    }

    #[test]
    fn typing_e_is_left_alone_even_after_a_lost_windows_key_release() {
        let mut keys = Keys::default();
        assert_eq!(keys.feed(&key(VK_E, true), true, || false), Verdict::Pass);
        assert_eq!(keys.feed(&key(VK_E, false), true, || false), Verdict::Pass);
        // Win+L: the Windows key went down, the session locked, and the hook
        // never saw the release. The keyboard says it is up, so `e` is typing.
        assert_eq!(keys.feed(&key(VK_LWIN, true), true, || true), Verdict::Pass);
        assert_eq!(keys.feed(&key(VK_E, true), true, || false), Verdict::Pass);
    }

    #[test]
    fn other_chords_injected_keys_and_a_foreign_handler_are_not_taken() {
        let mut keys = Keys::default();
        let mut shifted = key(VK_E, true);
        shifted.other_modifier = true;
        assert_eq!(keys.feed(&shifted, true, || true), Verdict::Decline("another modifier is down"));
        assert_eq!(keys.feed(&key(VK_E, true), false, || true), Verdict::Decline("Lyre is not the folder handler"));
        let mut sent = key(VK_E, true);
        sent.injected = true;
        assert_eq!(keys.feed(&sent, true, || true), Verdict::Pass);
        // Any other key with the Windows key held stays with the shell.
        assert_eq!(keys.feed(&key(0x44, true), true, || true), Verdict::Pass);
    }

    #[test]
    fn a_logon_entry_for_another_build_is_stale() {
        let installed = logon_command(r"C:\Users\ItsPotatoTime\AppData\Local\Lyre\lyre.exe");
        assert_eq!(installed, r#""C:\Users\ItsPotatoTime\AppData\Local\Lyre\lyre.exe" --win-e-agent"#);
        let debug = logon_command(r"C:\Projects\Lyre\rune-ui\target\debug\lyre-rune.exe");
        assert!(entry_is_stale(&debug, &installed));
        assert!(!entry_is_stale(&installed, &installed));
        // Windows paths ignore case, and a hand edit may leave a trailing space.
        assert!(!entry_is_stale(&format!("{} ", installed.to_lowercase()), &installed));
    }

    #[test]
    fn the_helper_is_asked_for_by_either_switch() {
        let args = |list: &[&str]| list.iter().map(|item| item.to_string()).collect::<Vec<_>>();
        assert!(helper_requested(args(&["lyre.exe", "--win-e-helper"])));
        assert!(helper_requested(args(&["lyre.exe", "--win-e-agent"])));
        assert!(!helper_requested(args(&["lyre.exe", r"C:\Windows"])));
    }

    #[test]
    fn the_helper_outlives_a_single_missed_check_but_not_two() {
        let mut misses = 0;
        assert!(still_wanted(&mut misses, true, false));
        assert!(still_wanted(&mut misses, false, true));
        assert!(still_wanted(&mut misses, false, false));
        assert!(!still_wanted(&mut misses, false, false));
        let mut misses = 0;
        assert!(still_wanted(&mut misses, false, false));
        assert!(still_wanted(&mut misses, true, false));
        assert!(still_wanted(&mut misses, false, false));
    }
}
