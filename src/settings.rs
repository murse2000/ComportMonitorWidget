//! 위젯 설정 저장 (`HKCU\Software\ComportMonitorWidget`).

use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
};

use crate::winutil::{from_wide_len, to_wide};

const SETTINGS_KEY: &str = r"Software\ComportMonitorWidget";

#[derive(Debug, Clone, Default)]
pub struct SavedState {
    pub position: Option<(i32, i32)>,
    pub always_on_top: Option<bool>,
    pub skipped_update: Option<String>,
}

fn open_key(access: u32, create: bool) -> Option<HKEY> {
    unsafe {
        let mut key: HKEY = null_mut();
        let path = to_wide(SETTINGS_KEY);
        let rc = if create {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                path.as_ptr(),
                0,
                null(),
                REG_OPTION_NON_VOLATILE,
                access,
                null(),
                &mut key,
                null_mut(),
            )
        } else {
            RegOpenKeyExW(HKEY_CURRENT_USER, path.as_ptr(), 0, access, &mut key)
        };
        if rc == ERROR_SUCCESS && !key.is_null() {
            Some(key)
        } else {
            None
        }
    }
}

unsafe fn read_dword(key: HKEY, name: &str) -> Option<u32> {
    let wide = to_wide(name);
    let mut value_type = 0u32;
    let mut data = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let rc = RegQueryValueExW(
        key,
        wide.as_ptr(),
        null(),
        &mut value_type,
        &mut data as *mut u32 as *mut u8,
        &mut size,
    );
    if rc == ERROR_SUCCESS && value_type == REG_DWORD && size == 4 {
        Some(data)
    } else {
        None
    }
}

unsafe fn read_string(key: HKEY, name: &str) -> Option<String> {
    let wide = to_wide(name);
    let mut value_type = 0u32;
    let mut size = 0u32;
    let rc = RegQueryValueExW(
        key,
        wide.as_ptr(),
        null(),
        &mut value_type,
        null_mut(),
        &mut size,
    );
    if rc != ERROR_SUCCESS || value_type != REG_SZ || size <= 2 || size > 4096 {
        return None;
    }
    let mut buf = vec![0u16; size as usize / 2 + 1];
    let mut read_size = size;
    let rc = RegQueryValueExW(
        key,
        wide.as_ptr(),
        null(),
        &mut value_type,
        buf.as_mut_ptr() as *mut u8,
        &mut read_size,
    );
    if rc == ERROR_SUCCESS {
        Some(from_wide_len(&buf, read_size as usize / 2))
    } else {
        None
    }
}

unsafe fn write_dword(key: HKEY, name: &str, value: u32) -> bool {
    let wide = to_wide(name);
    RegSetValueExW(
        key,
        wide.as_ptr(),
        0,
        REG_DWORD,
        &value as *const u32 as *const u8,
        4,
    ) == ERROR_SUCCESS
}

unsafe fn write_string(key: HKEY, name: &str, value: &str) -> bool {
    let wide_name = to_wide(name);
    let data = to_wide(value);
    RegSetValueExW(
        key,
        wide_name.as_ptr(),
        0,
        REG_SZ,
        data.as_ptr() as *const u8,
        (data.len() * 2) as u32,
    ) == ERROR_SUCCESS
}

pub fn load() -> SavedState {
    let Some(key) = open_key(KEY_READ, false) else {
        return SavedState::default();
    };
    let state = unsafe {
        let x = read_dword(key, "X").map(|v| v as i32);
        let y = read_dword(key, "Y").map(|v| v as i32);
        let position = x.zip(y);
        let always_on_top = read_dword(key, "AlwaysOnTop").map(|v| v != 0);
        let skipped_update = read_string(key, "SkippedUpdate").filter(|s| !s.is_empty());
        SavedState { position, always_on_top, skipped_update }
    };
    unsafe { RegCloseKey(key) };
    state
}

pub fn save_position(x: i32, y: i32) {
    let Some(key) = open_key(KEY_SET_VALUE, true) else {
        return;
    };
    unsafe {
        write_dword(key, "X", x as u32);
        write_dword(key, "Y", y as u32);
        RegCloseKey(key);
    }
}

pub fn save_always_on_top(enabled: bool) {
    let Some(key) = open_key(KEY_SET_VALUE, true) else {
        return;
    };
    unsafe {
        write_dword(key, "AlwaysOnTop", u32::from(enabled));
        RegCloseKey(key);
    }
}

pub fn save_skipped_update(tag: Option<&str>) {
    let Some(key) = open_key(KEY_SET_VALUE, true) else {
        return;
    };
    unsafe {
        match tag {
            Some(tag) if !tag.is_empty() => {
                write_string(key, "SkippedUpdate", tag);
            }
            _ => {
                let name = to_wide("SkippedUpdate");
                let rc = RegDeleteValueW(key, name.as_ptr());
                let _ = rc == ERROR_SUCCESS || rc == ERROR_FILE_NOT_FOUND;
            }
        }
        RegCloseKey(key);
    }
}
