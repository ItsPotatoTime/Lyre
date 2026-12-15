//! Opening files through Windows, and the registry reads Lyre's "Open with"
//! list is built from.
//!
//! Other programs' right-click items are not read here: `shellmenu` asks
//! Windows for its whole menu instead. Everything links to system libraries by
//! name, so no extra crate.

#[cfg(target_os = "windows")]
mod win {
    use std::ffi::c_void;

    const HKEY_CLASSES_ROOT: usize = 0xFFFF_FFFF_8000_0000;
    const HKEY_CURRENT_USER: usize = 0xFFFF_FFFF_8000_0001;
    const KEY_READ: u32 = 0x0002_0019;
    const REG_SZ: u32 = 1;
    const REG_EXPAND_SZ: u32 = 2;
    const REG_DWORD: u32 = 4;
    const SW_SHOWNORMAL: i32 = 1;

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegOpenKeyExW(
            key: usize,
            sub_key: *const u16,
            options: u32,
            access: u32,
            result: *mut usize,
        ) -> i32;
        fn RegEnumKeyExW(
            key: usize,
            index: u32,
            name: *mut u16,
            name_len: *mut u32,
            reserved: *mut u32,
            class: *mut u16,
            class_len: *mut u32,
            written: *mut u64,
        ) -> i32;
        fn RegQueryValueExW(
            key: usize,
            name: *const u16,
            reserved: *mut u32,
            kind: *mut u32,
            data: *mut u8,
            len: *mut u32,
        ) -> i32;
        fn RegCloseKey(key: usize) -> i32;
    }
    #[link(name = "shlwapi")]
    unsafe extern "system" {
        fn SHLoadIndirectString(
            source: *const u16,
            out: *mut u16,
            out_len: u32,
            reserved: *mut *mut c_void,
        ) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn ExpandEnvironmentStringsW(source: *const u16, out: *mut u16, out_len: u32) -> u32;
    }
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteExW(info: *mut ExecuteInfo) -> i32;
        fn SHOpenWithDialog(hwnd: isize, info: *const OpenAsInfo) -> i32;
    }
    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(reserved: *mut c_void, coinit: u32) -> i32;
    }

    #[repr(C)]
    struct OpenAsInfo {
        pcsz_file: *const u16,
        pcsz_class: *const u16,
        oaif_in_flags: u32,
    }

    #[repr(C)]
    struct ExecuteInfo {
        size: u32,
        mask: u32,
        window: usize,
        verb: *const u16,
        file: *const u16,
        parameters: *const u16,
        directory: *const u16,
        show: i32,
        instance: usize,
        id_list: *mut c_void,
        class: *const u16,
        class_key: usize,
        hot_key: u32,
        icon: usize,
        process: usize,
    }

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// A resource reference (`@%SystemRoot%\system32\shell32.dll,-8964`) resolved
    /// to the text it stands for; most shell and installer labels are stored so.
    fn indirect(text: &str) -> String {
        if !text.starts_with('@') {
            return text.to_string();
        }
        let source = wide(text);
        let mut buffer = vec![0u16; 512];
        let status = unsafe {
            SHLoadIndirectString(
                source.as_ptr(),
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                std::ptr::null_mut(),
            )
        };
        if status < 0 {
            return text.to_string();
        }
        let end = buffer.iter().position(|unit| *unit == 0).unwrap_or(0);
        String::from_utf16_lossy(&buffer[..end])
    }

    fn expand(text: &str) -> String {
        let source = wide(text);
        let mut buffer = vec![0u16; 1024];
        let written =
            unsafe { ExpandEnvironmentStringsW(source.as_ptr(), buffer.as_mut_ptr(), 1024) };
        if written == 0 || written as usize > 1024 {
            return text.to_string();
        }
        String::from_utf16_lossy(&buffer[..written as usize - 1])
    }

    /// One string value under `subkey`, with the shell's two indirections resolved.
    fn value(subkey: &str, name: Option<&str>) -> Option<String> {
        value_under(HKEY_CLASSES_ROOT, subkey, name)
    }

    /// The same read against any root: the per-user file associations live under
    /// `HKEY_CURRENT_USER`, not in `HKEY_CLASSES_ROOT`.
    fn value_under(root: usize, subkey: &str, name: Option<&str>) -> Option<String> {
        let path = wide(subkey);
        let mut key: usize = 0;
        if unsafe { RegOpenKeyExW(root, path.as_ptr(), 0, KEY_READ, &mut key) } != 0 {
            return None;
        }
        let name_wide = name.map(wide);
        let name_ptr = match &name_wide {
            Some(units) => units.as_ptr(),
            None => std::ptr::null(),
        };
        let mut kind = 0u32;
        let mut len = 0u32;
        let sized = unsafe {
            RegQueryValueExW(
                key,
                name_ptr,
                std::ptr::null_mut(),
                &mut kind,
                std::ptr::null_mut(),
                &mut len,
            )
        };
        if sized != 0 || len == 0 {
            unsafe { RegCloseKey(key) };
            return None;
        }
        let mut bytes = vec![0u8; len as usize];
        let read = unsafe {
            RegQueryValueExW(
                key,
                name_ptr,
                std::ptr::null_mut(),
                &mut kind,
                bytes.as_mut_ptr(),
                &mut len,
            )
        };
        unsafe { RegCloseKey(key) };
        if read != 0 || (kind != REG_SZ && kind != REG_EXPAND_SZ) {
            return None;
        }
        bytes.truncate(len as usize);
        let mut units: Vec<u16> = Vec::with_capacity(bytes.len() / 2);
        let mut i = 0;
        while i + 1 < bytes.len() {
            units.push(u16::from_le_bytes([bytes[i], bytes[i + 1]]));
            i += 2;
        }
        while units.last() == Some(&0) {
            units.pop();
        }
        let text = String::from_utf16(&units).ok()?;
        let text = if kind == REG_EXPAND_SZ {
            expand(&text)
        } else {
            text
        };
        let text = indirect(&text);
        let text = text.trim();
        if text.is_empty() {
            None
        } else {
            Some(text.to_string())
        }
    }

    fn key_exists(subkey: &str) -> bool {
        let path = wide(subkey);
        let mut key: usize = 0;
        if unsafe { RegOpenKeyExW(HKEY_CLASSES_ROOT, path.as_ptr(), 0, KEY_READ, &mut key) } != 0 {
            return false;
        }
        unsafe { RegCloseKey(key) };
        true
    }

    fn subkeys(subkey: &str) -> Vec<String> {
        let path = wide(subkey);
        let mut key: usize = 0;
        if unsafe { RegOpenKeyExW(HKEY_CLASSES_ROOT, path.as_ptr(), 0, KEY_READ, &mut key) } != 0 {
            return Vec::new();
        }
        let mut names = Vec::new();
        let mut index = 0u32;
        loop {
            let mut buffer = vec![0u16; 512];
            let mut len = buffer.len() as u32;
            let status = unsafe {
                RegEnumKeyExW(
                    key,
                    index,
                    buffer.as_mut_ptr(),
                    &mut len,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            if status != 0 {
                break;
            }
            names.push(String::from_utf16_lossy(&buffer[..len as usize]));
            index += 1;
        }
        unsafe { RegCloseKey(key) };
        names
    }

    fn execute(verb: &str, file: &str, parameters: Option<&str>) -> Result<(), String> {
        let verb_w = wide(verb);
        let file_w = wide(file);
        let params_w = parameters.map(wide);
        let mut info: ExecuteInfo = unsafe { std::mem::zeroed() };
        info.size = std::mem::size_of::<ExecuteInfo>() as u32;
        info.verb = verb_w.as_ptr();
        info.file = file_w.as_ptr();
        info.parameters = params_w.as_ref().map_or(std::ptr::null(), |p| p.as_ptr());
        info.show = SW_SHOWNORMAL;
        if unsafe { ShellExecuteExW(&mut info) } == 0 {
            return Err("Windows could not run that item".into());
        }
        Ok(())
    }

    /// Open a file through one specific registered class rather than whatever
    /// the machine would pick. `lpClass` names the handler (a ProgID) and the
    /// open verb runs it, which is how an "Open with" row is honoured.
    pub fn open_as(prog_id: &str, path: &str) -> Result<(), String> {
        let verb_w = wide("open");
        let file_w = wide(path);
        let class_w = wide(prog_id);
        let mut info: ExecuteInfo = unsafe { std::mem::zeroed() };
        info.size = std::mem::size_of::<ExecuteInfo>() as u32;
        info.verb = verb_w.as_ptr();
        info.file = file_w.as_ptr();
        info.class = class_w.as_ptr();
        info.show = SW_SHOWNORMAL;
        if unsafe { ShellExecuteExW(&mut info) } == 0 {
            return Err(format!("Windows could not start {prog_id}."));
        }
        Ok(())
    }

    /// Registry reads for the "Open with" list, which browses the same classes
    /// from a different direction than the context-menu verbs do.
    pub fn reg_string(key: &str, name: Option<&str>) -> Option<String> {
        value(key, name)
    }

    pub fn reg_user_string(key: &str, name: Option<&str>) -> Option<String> {
        value_under(HKEY_CURRENT_USER, key, name)
    }

    pub fn reg_subkeys(key: &str) -> Vec<String> {
        subkeys(key)
    }

    pub fn reg_key_exists(key: &str) -> bool {
        key_exists(key)
    }

    /// A DWORD under `HKEY_CURRENT_USER`, which is where the per-user
    /// appearance choice lives.
    pub fn reg_dword(key: &str, name: Option<&str>) -> Option<u32> {
        let path = wide(key);
        let mut handle: usize = 0;
        if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, path.as_ptr(), 0, KEY_READ, &mut handle) } != 0 {
            return None;
        }
        let name_wide = name.map(wide);
        let name_ptr = name_wide
            .as_ref()
            .map_or(std::ptr::null(), |units| units.as_ptr());
        let mut kind = 0u32;
        let mut value = 0u32;
        let mut len = std::mem::size_of::<u32>() as u32;
        let read = unsafe {
            RegQueryValueExW(
                handle,
                name_ptr,
                std::ptr::null_mut(),
                &mut kind,
                &mut value as *mut u32 as *mut u8,
                &mut len,
            )
        };
        unsafe { RegCloseKey(handle) };
        (read == 0 && kind == REG_DWORD).then_some(value)
    }

    /// Whether `key` defines a value at all. `SupportedTypes` records a type by
    /// the value's *name* and leaves its data empty, so reading it back yields
    /// nothing; only its presence answers.
    pub fn reg_has_value(key: &str, name: &str) -> bool {
        let path = wide(key);
        let mut handle: usize = 0;
        if unsafe { RegOpenKeyExW(HKEY_CLASSES_ROOT, path.as_ptr(), 0, KEY_READ, &mut handle) } != 0 {
            return false;
        }
        let name_wide = wide(name);
        let mut kind = 0u32;
        let mut len = 0u32;
        let status = unsafe {
            RegQueryValueExW(
                handle,
                name_wide.as_ptr(),
                std::ptr::null_mut(),
                &mut kind,
                std::ptr::null_mut(),
                &mut len,
            )
        };
        unsafe { RegCloseKey(handle) };
        status == 0
    }

    pub fn open_default(path: &str) -> Result<(), String> {
        execute("open", path, None)
    }

    pub fn open_with_picker(path: &str) -> Result<(), String> {
        const SEE_MASK_INVOKEIDLIST: u32 = 0x0000_000C;
        const COINIT_APARTMENTTHREADED: u32 = 0x2;
        const OAIF_ALLOW_REGISTRATION: u32 = 0x0000_0001;
        const OAIF_REGISTER_EXT: u32 = 0x0000_0002;
        const OAIF_EXEC: u32 = 0x0000_0004;
        const E_CANCELLED: i32 = -2147023673; // HRESULT_FROM_WIN32(ERROR_CANCELLED)
        let hwnd = crate::frame::hwnd().unwrap_or(0);
        let verb_w = wide("openas");
        let file_w = wide(path);
        let mut exec: ExecuteInfo = unsafe { std::mem::zeroed() };
        exec.size = std::mem::size_of::<ExecuteInfo>() as u32;
        exec.mask = SEE_MASK_INVOKEIDLIST;
        exec.window = hwnd as usize;
        exec.verb = verb_w.as_ptr();
        exec.file = file_w.as_ptr();
        exec.show = SW_SHOWNORMAL;
        if unsafe { ShellExecuteExW(&mut exec) } != 0 {
            return Ok(());
        }
        let info = OpenAsInfo {
            pcsz_file: file_w.as_ptr(),
            pcsz_class: std::ptr::null(),
            oaif_in_flags: OAIF_ALLOW_REGISTRATION | OAIF_REGISTER_EXT | OAIF_EXEC,
        };
        let hr = unsafe {
            let _ = CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED);
            SHOpenWithDialog(hwnd, &info)
        };
        if hr == 0 || hr == E_CANCELLED {
            Ok(())
        } else {
            Err("Windows could not open the application picker.".into())
        }
    }
}

#[cfg(target_os = "windows")]
pub use win::{
    open_as, open_default, open_with_picker, reg_dword, reg_has_value, reg_key_exists, reg_string,
    reg_subkeys, reg_user_string,
};

#[cfg(not(target_os = "windows"))]
mod other {
    pub fn open_default(_path: &str) -> Result<(), String> {
        Err("Opening files needs Windows.".into())
    }
    pub fn open_with_picker(_path: &str) -> Result<(), String> {
        Err("Open with needs Windows.".into())
    }
}

#[cfg(not(target_os = "windows"))]
pub use other::{open_default, open_with_picker};
