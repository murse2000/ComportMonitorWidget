//! Windows 시작 시 자동 실행 레지스트리 관리 (`HKCU\...\Run`).

use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
};

use crate::winutil::{from_wide_len, to_wide};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// 표시 이름과 분리된 안정적인 레지스트리 값 이름.
const VALUE_NAME: &str = "ComportMonitorWidget";

/// 저장된 실행 명령이 현재 실행 파일을 가리키는지 확인한다.
pub fn is_startup_enabled() -> bool {
    let Some(command) = read_startup_command() else {
        return false;
    };
    let Ok(current) = std::env::current_exe() else {
        return false;
    };
    let stored = command.trim().trim_matches('"');
    let stored_path = std::path::Path::new(stored);
    match (std::fs::canonicalize(stored_path), std::fs::canonicalize(&current)) {
        (Ok(a), Ok(b)) => a == b,
        _ => stored.eq_ignore_ascii_case(&current.to_string_lossy()),
    }
}

fn read_startup_command() -> Option<String> {
    unsafe {
        let mut key: HKEY = null_mut();
        let path = to_wide(RUN_KEY);
        if RegOpenKeyExW(HKEY_CURRENT_USER, path.as_ptr(), 0, KEY_READ, &mut key) != ERROR_SUCCESS
        {
            return None;
        }
        let name = to_wide(VALUE_NAME);
        let mut value_type = 0u32;
        let mut size = 0u32;
        let rc = RegQueryValueExW(
            key,
            name.as_ptr(),
            null(),
            &mut value_type,
            null_mut(),
            &mut size,
        );
        if rc != ERROR_SUCCESS || value_type != REG_SZ || size <= 2 {
            RegCloseKey(key);
            return None;
        }
        let mut buf = vec![0u16; (size as usize) / 2 + 1];
        let mut read_size = size;
        let rc = RegQueryValueExW(
            key,
            name.as_ptr(),
            null(),
            &mut value_type,
            buf.as_mut_ptr() as *mut u8,
            &mut read_size,
        );
        RegCloseKey(key);
        if rc != ERROR_SUCCESS {
            return None;
        }
        Some(from_wide_len(&buf, read_size as usize / 2))
    }
}

pub fn set_startup(enabled: bool) -> Result<(), String> {
    unsafe {
        let mut key: HKEY = null_mut();
        let path = to_wide(RUN_KEY);
        let rc = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            path.as_ptr(),
            0,
            null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE | KEY_READ,
            null(),
            &mut key,
            null_mut(),
        );
        if rc != ERROR_SUCCESS {
            return Err(format!("레지스트리 키를 열 수 없습니다. (오류 {rc})"));
        }
        let name = to_wide(VALUE_NAME);
        let result = if enabled {
            let exe = match std::env::current_exe() {
                Ok(path) => path,
                Err(e) => {
                    RegCloseKey(key);
                    return Err(format!("실행 파일 경로를 확인할 수 없습니다: {e}"));
                }
            };
            let command = format!("\"{}\"", exe.display());
            let data = to_wide(&command);
            RegSetValueExW(
                key,
                name.as_ptr(),
                0,
                REG_SZ,
                data.as_ptr() as *const u8,
                (data.len() * 2) as u32,
            )
        } else {
            let rc = RegDeleteValueW(key, name.as_ptr());
            if rc == ERROR_FILE_NOT_FOUND {
                ERROR_SUCCESS
            } else {
                rc
            }
        };
        RegCloseKey(key);
        if result == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(format!("시작 프로그램 설정에 실패했습니다. (오류 {result})"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn value_name_is_stable() {
        // 표시 이름 변경과 무관하게 레지스트리 값 이름이 고정되어야 한다.
        assert_eq!(VALUE_NAME, "ComportMonitorWidget");
    }
}
