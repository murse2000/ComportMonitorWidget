//! COM 포트 열거.
//!
//! 1차 소스: SetupAPI `Ports (COM & LPT)` 클래스의 현재 연결 장치 (상태 포함)
//! 2차 폴백: `HKLM\HARDWARE\DEVICEMAP\SERIALCOMM` (상태는 Unknown)

use std::collections::BTreeMap;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_DevNode_Status, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo,
    SetupDiGetClassDevsW, SetupDiGetDeviceRegistryPropertyW, CR_SUCCESS, DIGCF_PRESENT,
    GUID_DEVCLASS_PORTS, HDEVINFO, SP_DEVINFO_DATA, SPDRP_DEVICEDESC, SPDRP_FRIENDLYNAME,
};
use windows_sys::Win32::Foundation::{
    ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegEnumValueW, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ,
};

use crate::winutil::{from_wide_len, from_wide_until_nul, to_wide};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortStatus {
    Working,
    /// Configuration Manager problem code (10, 28, 43 등).
    Error(u32),
    /// 레지스트리 폴백에서만 발견되어 동작 여부를 확인하지 못한 포트.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortInfo {
    pub port: String,
    pub name: String,
    pub status: PortStatus,
}

impl PortInfo {
    pub fn is_working(&self) -> bool {
        self.status == PortStatus::Working
    }

    pub fn is_error(&self) -> bool {
        matches!(self.status, PortStatus::Error(_))
    }
}

#[derive(Debug, Clone, Default)]
pub struct PortSnapshot {
    pub ports: Vec<PortInfo>,
    /// SetupAPI와 레지스트리 폴백 모두 실패했을 때의 설명.
    pub error: Option<String>,
}

/// 장치 이름에서 `(COMx)` 포트 이름을 추출한다.
pub fn extract_port(name: &str) -> Option<String> {
    let lower = name.to_ascii_lowercase();
    let start = lower.rfind("(com")?;
    let end = name[start..].find(')')? + start;
    let inner = name.get(start + 1..end)?;
    normalize_port(inner)
}

/// `com12` → `COM12`. 형식이 `COM` + 숫자가 아니면 None.
pub fn normalize_port(text: &str) -> Option<String> {
    // UTF-8 바이트 경계 패닉을 피하려고 ASCII 바이트로만 검사한다.
    if !text.is_ascii() || text.len() < 4 || text.len() > 8 {
        return None;
    }
    let bytes = text.as_bytes();
    if !bytes[..3].eq_ignore_ascii_case(b"com") {
        return None;
    }
    let digits = &bytes[3..];
    if !digits.iter().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let number: u32 = std::str::from_utf8(digits).ok()?.parse().ok()?;
    Some(format!("COM{number}"))
}

/// 장치 이름에서 표시용 이름(포트 표기 제거)을 만든다.
pub fn display_name(full_name: &str, fallback: &str) -> String {
    let lower = full_name.to_ascii_lowercase();
    let name = match lower.rfind("(com") {
        Some(marker) => full_name[..marker].trim(),
        None => full_name.trim(),
    };
    let name = if name.is_empty() { fallback } else { name };
    sanitize(name)
}

/// 외부(WMI/레지스트리) 문자열에서 제어 문자를 제거하고 길이를 제한한다.
fn sanitize(text: &str) -> String {
    let cleaned: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.chars().count() > 160 {
        let mut shortened: String = trimmed.chars().take(159).collect();
        shortened.push('…');
        shortened
    } else {
        trimmed.to_string()
    }
}

/// COM 번호(숫자) 기준 정렬 키. 파싱 실패 시 뒤로 보낸다.
pub fn port_number(port: &str) -> u32 {
    let bytes = port.as_bytes();
    if bytes.len() > 3 && bytes[..3].eq_ignore_ascii_case(b"com") {
        let digits = &bytes[3..];
        if !digits.is_empty() && digits.iter().all(|b| b.is_ascii_digit()) {
            return std::str::from_utf8(digits)
                .ok()
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(u32::MAX);
        }
    }
    u32::MAX
}

pub fn sort_ports(ports: &mut [PortInfo]) {
    ports.sort_by(|a, b| {
        port_number(&a.port)
            .cmp(&port_number(&b.port))
            .then_with(|| a.port.cmp(&b.port))
    });
}

pub fn read_ports() -> PortSnapshot {
    let mut ports = BTreeMap::<String, PortInfo>::new();
    let setupapi_ok = read_from_setupapi(&mut ports);
    let (found_in_registry, registry_ok) = read_from_registry_fallback(&mut ports);

    let mut list: Vec<PortInfo> = ports.into_values().collect();
    sort_ports(&mut list);
    let error = if !setupapi_ok && !registry_ok && !found_in_registry && list.is_empty() {
        Some("포트 정보를 읽지 못했습니다".to_string())
    } else {
        None
    };
    PortSnapshot { ports: list, error }
}

fn read_from_setupapi(ports: &mut BTreeMap<String, PortInfo>) -> bool {
    unsafe {
        let set: HDEVINFO = SetupDiGetClassDevsW(&GUID_DEVCLASS_PORTS, null(), null_mut(), DIGCF_PRESENT);
        if set == 0 || set == INVALID_HANDLE_VALUE as isize {
            return false;
        }

        let mut index = 0u32;
        loop {
            let mut data: SP_DEVINFO_DATA = zeroed();
            data.cbSize = size_of::<SP_DEVINFO_DATA>() as u32;
            if SetupDiEnumDeviceInfo(set, index, &mut data) == 0 {
                break;
            }
            index += 1;

            let Some(full_name) = registry_string(set, &data, SPDRP_FRIENDLYNAME)
                .or_else(|| registry_string(set, &data, SPDRP_DEVICEDESC))
            else {
                continue;
            };
            let Some(port) = extract_port(&full_name) else {
                continue;
            };

            let mut status_flags = 0u32;
            let mut problem = 0u32;
            let status = if CM_Get_DevNode_Status(&mut status_flags, &mut problem, data.DevInst, 0)
                == CR_SUCCESS
            {
                if problem == 0 {
                    PortStatus::Working
                } else {
                    PortStatus::Error(problem)
                }
            } else {
                PortStatus::Unknown
            };

            ports.entry(port.clone()).or_insert_with(|| PortInfo {
                name: display_name(&full_name, &port),
                port,
                status,
            });
        }
        SetupDiDestroyDeviceInfoList(set);
        true
    }
}

fn registry_string(set: HDEVINFO, data: &SP_DEVINFO_DATA, property: u32) -> Option<String> {
    unsafe {
        let mut reg_type = 0u32;
        let mut needed = 0u32;
        let _ = SetupDiGetDeviceRegistryPropertyW(
            set,
            data,
            property,
            &mut reg_type,
            null_mut(),
            0,
            &mut needed,
        );
        if needed == 0 {
            return None;
        }
        let mut buf = vec![0u16; (needed as usize).div_ceil(2) + 1];
        let ok = SetupDiGetDeviceRegistryPropertyW(
            set,
            data,
            property,
            &mut reg_type,
            buf.as_mut_ptr() as *mut u8,
            (buf.len() * 2) as u32,
            &mut needed,
        );
        if ok == 0 || reg_type != REG_SZ {
            return None;
        }
        Some(from_wide_until_nul(&buf))
    }
}

/// 반환값: (포트 발견 여부, 레지스트리 키 열기/열거 성공 여부).
fn read_from_registry_fallback(ports: &mut BTreeMap<String, PortInfo>) -> (bool, bool) {
    let mut found = false;
    unsafe {
        let mut key: HKEY = null_mut();
        let subkey = to_wide(r"HARDWARE\DEVICEMAP\SERIALCOMM");
        let open_rc = RegOpenKeyExW(HKEY_LOCAL_MACHINE, subkey.as_ptr(), 0, KEY_READ, &mut key);
        if open_rc != ERROR_SUCCESS {
            // 키가 없는 것은 정상(직렬 포트 없음)으로 간주한다.
            return (false, open_rc == 2 /* ERROR_FILE_NOT_FOUND */);
        }

        let mut index = 0u32;
        loop {
            let mut name_buf = [0u16; 512];
            let mut name_len = name_buf.len() as u32;
            let mut data_buf = [0u8; 1024];
            let mut data_len = data_buf.len() as u32;
            let mut value_type = 0u32;

            let rc = RegEnumValueW(
                key,
                index,
                name_buf.as_mut_ptr(),
                &mut name_len,
                null(),
                &mut value_type,
                data_buf.as_mut_ptr(),
                &mut data_len,
            );
            index += 1;
            if rc == ERROR_NO_MORE_ITEMS {
                break;
            }
            if rc != ERROR_SUCCESS || value_type != REG_SZ {
                continue;
            }

            let units = (data_len as usize / 2).min(data_buf.len() / 2);
            let raw_port = from_wide_len(
                std::slice::from_raw_parts(data_buf.as_ptr() as *const u16, units),
                units,
            );
            let Some(port) = normalize_port(raw_port.trim()) else {
                continue;
            };
            found = true;
            if ports.contains_key(&port) {
                continue;
            }
            let value_name = from_wide_len(&name_buf, name_len as usize);
            let device = value_name
                .rsplit('\\')
                .next()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("시리얼 포트");
            ports.insert(
                port.clone(),
                PortInfo {
                    port,
                    name: sanitize(device),
                    status: PortStatus::Unknown,
                },
            );
        }
        RegCloseKey(key);
    }
    (found, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn port(name: &str, status: PortStatus) -> PortInfo {
        PortInfo { port: name.into(), name: "dev".into(), status }
    }

    #[test]
    fn extracts_port_from_device_names() {
        assert_eq!(extract_port("USB Serial Device (COM12)").as_deref(), Some("COM12"));
        assert_eq!(extract_port("Prolific USB-to-Serial Comm Port (COM3)").as_deref(), Some("COM3"));
        assert_eq!(extract_port("Standard Serial over Bluetooth link (com5)").as_deref(), Some("COM5"));
        assert_eq!(extract_port("Not a serial device"), None);
        assert_eq!(extract_port(""), None);
        assert_eq!(extract_port("(COM)"), None);
        assert_eq!(extract_port("(COMX)"), None);
        assert_eq!(extract_port("(COM12A)"), None);
        assert_eq!(extract_port("(COM 3)"), None);
        assert_eq!(extract_port("(COM3 )"), None);
        assert_eq!(extract_port("(COM Port)"), None);
    }

    #[test]
    fn display_name_strips_port_marker_and_sanitizes() {
        assert_eq!(display_name("USB Serial Device (COM12)", "COM12"), "USB Serial Device");
        assert_eq!(display_name("  (COM4)", "COM4"), "COM4");
        assert_eq!(display_name("Serial Adapter (com9)", "COM9"), "Serial Adapter");
        assert_eq!(display_name("Plain name", "COM1"), "Plain name");
        assert_eq!(display_name("Bad\nname\t(COM1)", "COM1"), "Bad name");
    }

    #[test]
    fn sorts_ports_numerically() {
        let mut list = vec![
            port("COM10", PortStatus::Working),
            port("COM2", PortStatus::Working),
            port("COM1", PortStatus::Error(43)),
        ];
        sort_ports(&mut list);
        let ports: Vec<&str> = list.iter().map(|p| p.port.as_str()).collect();
        assert_eq!(ports, ["COM1", "COM2", "COM10"]);
        assert_eq!(port_number("COM12"), 12);
        assert_eq!(port_number("COM"), u32::MAX);
        assert_eq!(port_number("A"), u32::MAX);
        assert_eq!(port_number("COM 3"), u32::MAX);
        assert_eq!(port_number("COM+3"), u32::MAX);
    }

    #[test]
    fn normalizes_ports_strictly() {
        assert_eq!(normalize_port("com07").as_deref(), Some("COM7"));
        assert_eq!(normalize_port("COM12").as_deref(), Some("COM12"));
        assert_eq!(normalize_port(" com07 "), None);
        assert_eq!(normalize_port("COM"), None);
        assert_eq!(normalize_port("LPT1"), None);
        assert_eq!(normalize_port("COM+3"), None);
        // 멀티바이트 UTF-8 문자가 짧은 길이로 들어와도 패닉 없이 거부해야 한다.
        assert_eq!(normalize_port("éé"), None);
        assert_eq!(normalize_port("ééé"), None);
        assert_eq!(port_number("éé"), u32::MAX);
    }

    #[test]
    fn status_helpers() {
        assert!(port("COM1", PortStatus::Working).is_working());
        assert!(!port("COM1", PortStatus::Working).is_error());
        assert!(port("COM1", PortStatus::Error(10)).is_error());
        assert!(!port("COM1", PortStatus::Unknown).is_working());
    }
}
