//! PE 실행 파일 시그니처와 버전 리소스(VS_FIXEDFILEINFO) 검증.

use std::ffi::c_void;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr;

use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};

use super::{UpdateError, Version};

const FIXED_FILE_INFO_SIZE: usize = 52;
const FIXED_FILE_INFO_SIGNATURE: u32 = 0xFEEF_04BD;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FixedFileVersion {
    pub major: u16,
    pub minor: u16,
    pub patch: u16,
    pub revision: u16,
}

/// VS_FIXEDFILEINFO 버퍼(최소 52바이트)에서 파일 버전 4요소를 읽는다.
pub fn parse_fixed_file_info(bytes: &[u8]) -> Option<FixedFileVersion> {
    if bytes.len() < FIXED_FILE_INFO_SIZE {
        return None;
    }
    let read_u32 = |offset: usize| -> u32 {
        u32::from_le_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ])
    };
    if read_u32(0) != FIXED_FILE_INFO_SIGNATURE {
        return None;
    }
    let version_ms = read_u32(8);
    let version_ls = read_u32(12);
    Some(FixedFileVersion {
        major: (version_ms >> 16) as u16,
        minor: (version_ms & 0xffff) as u16,
        patch: (version_ls >> 16) as u16,
        revision: (version_ls & 0xffff) as u16,
    })
}

/// MZ 헤더와 PE\0\0 시그니처가 있는지 확인한다.
pub fn has_pe_signature(path: &Path) -> Result<bool, String> {
    let mut file = File::open(path).map_err(|e| format!("파일을 열 수 없습니다: {e}"))?;
    let mut dos_header = [0u8; 64];
    if file.read_exact(&mut dos_header).is_err() {
        return Ok(false);
    }
    if &dos_header[0..2] != b"MZ" {
        return Ok(false);
    }
    let e_lfanew = u32::from_le_bytes([
        dos_header[0x3c],
        dos_header[0x3d],
        dos_header[0x3e],
        dos_header[0x3f],
    ]) as u64;
    let file_len = file
        .metadata()
        .map_err(|e| format!("파일 크기를 확인할 수 없습니다: {e}"))?
        .len();
    let Some(signature_end) = e_lfanew.checked_add(4) else {
        return Ok(false);
    };
    if signature_end > file_len {
        return Ok(false);
    }
    file.seek(SeekFrom::Start(e_lfanew))
        .map_err(|e| format!("PE 헤더 위치로 이동할 수 없습니다: {e}"))?;
    let mut signature = [0u8; 4];
    if file.read_exact(&mut signature).is_err() {
        return Ok(false);
    }
    Ok(&signature == b"PE\0\0")
}

/// version.dll 리소스에서 VS_FIXEDFILEINFO의 파일 버전을 읽는다.
pub fn read_file_version(path: &Path) -> Result<FixedFileVersion, String> {
    let path_w: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut handle: u32 = 0;
    let size = unsafe { GetFileVersionInfoSizeW(path_w.as_ptr(), &mut handle) };
    if size == 0 {
        let code = unsafe { GetLastError() };
        return Err(format!(
            "버전 리소스를 찾을 수 없습니다 (Win32 오류 {code})."
        ));
    }
    let mut buffer = vec![0u8; size as usize];
    let ok = unsafe {
        GetFileVersionInfoW(
            path_w.as_ptr(),
            0,
            size,
            buffer.as_mut_ptr() as *mut c_void,
        )
    };
    if ok == 0 {
        let code = unsafe { GetLastError() };
        return Err(format!(
            "버전 리소스를 읽지 못했습니다 (Win32 오류 {code})."
        ));
    }

    // 루트 블록 "\" (단일 역슬래시 + NUL)
    let root_block: [u16; 2] = [b'\\' as u16, 0];
    let mut info_ptr: *mut c_void = ptr::null_mut();
    let mut info_len: u32 = 0;
    let ok = unsafe {
        VerQueryValueW(
            buffer.as_ptr() as *const c_void,
            root_block.as_ptr(),
            &mut info_ptr,
            &mut info_len,
        )
    };
    if ok == 0 || info_ptr.is_null() {
        let code = unsafe { GetLastError() };
        return Err(format!(
            "버전 리소스의 루트 블록을 찾지 못했습니다 (Win32 오류 {code})."
        ));
    }
    if (info_len as usize) < FIXED_FILE_INFO_SIZE {
        return Err("버전 리소스 크기가 VS_FIXEDFILEINFO보다 작습니다.".to_string());
    }
    let bytes = unsafe { std::slice::from_raw_parts(info_ptr as *const u8, info_len as usize) };
    parse_fixed_file_info(bytes).ok_or_else(|| "VS_FIXEDFILEINFO 서명이 올바르지 않습니다.".to_string())
}

/// 다운로드한 파일이 PE 실행 파일이며 major/minor/patch가 기대 버전과 같은지 검증한다.
/// (revision은 무시한다.)
pub fn verify_pe_version(path: &Path, expected: &Version) -> Result<(), UpdateError> {
    match has_pe_signature(path) {
        Ok(true) => {}
        Ok(false) => {
            return Err(UpdateError::VersionMismatch(
                "업데이트 파일이 올바른 PE 실행 파일이 아닙니다.".to_string(),
            ))
        }
        Err(error) => {
            return Err(UpdateError::VersionMismatch(format!(
                "업데이트 파일을 확인할 수 없습니다: {error}"
            )))
        }
    }

    let actual = read_file_version(path).map_err(|error| {
        UpdateError::VersionMismatch(format!(
            "업데이트 실행 파일의 버전 정보를 확인할 수 없습니다: {error}"
        ))
    })?;

    if actual.major as u32 != expected.major
        || actual.minor as u32 != expected.minor
        || actual.patch as u32 != expected.patch
    {
        return Err(UpdateError::VersionMismatch(format!(
            "업데이트 실행 파일의 버전({}.{}.{}.{})이 기대한 버전({})과 일치하지 않습니다.",
            actual.major,
            actual.minor,
            actual.patch,
            actual.revision,
            expected.label()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update::sha256::generate_guid_hex;
    use std::fs;

    fn fixed_info(signature: u32, ms: u32, ls: u32) -> Vec<u8> {
        let mut bytes = vec![0u8; FIXED_FILE_INFO_SIZE];
        bytes[0..4].copy_from_slice(&signature.to_le_bytes());
        bytes[8..12].copy_from_slice(&ms.to_le_bytes());
        bytes[12..16].copy_from_slice(&ls.to_le_bytes());
        bytes
    }

    #[test]
    fn parses_fixed_file_info() {
        let ms = (1u32 << 16) | 2;
        let ls = (3u32 << 16) | 4;
        let bytes = fixed_info(FIXED_FILE_INFO_SIGNATURE, ms, ls);
        let parsed = parse_fixed_file_info(&bytes).unwrap();
        assert_eq!(
            parsed,
            FixedFileVersion {
                major: 1,
                minor: 2,
                patch: 3,
                revision: 4
            }
        );
    }

    #[test]
    fn rejects_invalid_fixed_file_info() {
        let ms = (1u32 << 16) | 0;
        let ls = 0;
        assert!(parse_fixed_file_info(&[]).is_none());
        assert!(parse_fixed_file_info(&fixed_info(0x1234_5678, ms, ls)).is_none());
        let short = &fixed_info(FIXED_FILE_INFO_SIGNATURE, ms, ls)[..51];
        assert!(parse_fixed_file_info(short).is_none());
    }

    #[test]
    fn rejects_non_pe_file_and_fake_pe_file() {
        let dir = std::env::temp_dir().join(format!("cmw-pe-test-{}", generate_guid_hex()));
        fs::create_dir_all(&dir).unwrap();

        let text_file = dir.join("not-pe.exe");
        fs::write(&text_file, b"this is not a PE file").unwrap();
        assert!(!has_pe_signature(&text_file).unwrap());
        let err = verify_pe_version(&text_file, &Version { major: 1, minor: 0, patch: 0 })
            .unwrap_err();
        assert!(matches!(err, UpdateError::VersionMismatch(_)));

        // MZ 시그니처만 있고 PE 헤더가 없는 파일
        let mut fake = vec![0u8; 128];
        fake[0] = b'M';
        fake[1] = b'Z';
        fake[0x3c..0x40].copy_from_slice(&64u32.to_le_bytes());
        let fake_file = dir.join("fake-pe.exe");
        fs::write(&fake_file, &fake).unwrap();
        assert!(!has_pe_signature(&fake_file).unwrap());

        // e_lfanew가 파일 범위를 벗어난 파일
        fake[0x3c..0x40].copy_from_slice(&0xFFFF_FFF0u32.to_le_bytes());
        fs::write(&fake_file, &fake).unwrap();
        assert!(!has_pe_signature(&fake_file).unwrap());

        let missing = dir.join("missing.exe");
        assert!(verify_pe_version(&missing, &Version { major: 1, minor: 0, patch: 0 }).is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}
