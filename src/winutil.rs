//! Win32 문자열 공통 유틸리티.

/// NUL 종료 UTF-16 버퍼를 만든다.
pub fn to_wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// NUL 종료 UTF-16 문자열을 `String`으로 변환한다.
pub fn from_wide_until_nul(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

/// 고정 UTF-16 버퍼 전체(길이 지정)를 `String`으로 변환한다.
pub fn from_wide_len(buf: &[u16], len: usize) -> String {
    let len = len.min(buf.len());
    let actual = buf[..len].iter().position(|&c| c == 0).unwrap_or(len);
    String::from_utf16_lossy(&buf[..actual])
}
