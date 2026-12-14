//! WinHTTP 기반 최소 HTTPS GET 클라이언트.
//!
//! - 리다이렉트 자동 추적(HTTPS → HTTP 다운그레이드는 금지)
//! - 연결/해석 15초, 전송/수신 30초 타임아웃
//! - 인증서 검증은 WinHTTP 기본 정책(SChannel)을 그대로 사용한다.

use std::ffi::c_void;
use std::ptr;

use windows_sys::Win32::Foundation::{GetLastError, HANDLE};
use windows_sys::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetOption, WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2,
    WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3, WINHTTP_OPTION_MAX_HTTP_AUTOMATIC_REDIRECTS,
    WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP,
    WINHTTP_OPTION_SECURE_PROTOCOLS, WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_FLAG_NUMBER64, WINHTTP_QUERY_STATUS_CODE,
};

const RESOLVE_TIMEOUT_MS: i32 = 15_000;
const CONNECT_TIMEOUT_MS: i32 = 15_000;
const SEND_TIMEOUT_MS: i32 = 30_000;
const RECEIVE_TIMEOUT_MS: i32 = 30_000;
const MAX_REDIRECTS: u32 = 10;

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            WinHttpCloseHandle(self.0);
        }
    }
}

/// 살아 있는 HTTP 응답. 본문은 `read_chunk`로 스트리밍한다.
pub struct Response {
    // 드롭 순서: 요청 → 연결 → 세션
    request: Handle,
    _connect: Handle,
    _session: Handle,
    pub status: u32,
    /// Content-Length 헤더가 있을 때만 Some. 청크 전송이면 None.
    pub content_length: Option<u64>,
}

impl Response {
    /// 최대 `buf.len()` 바이트를 읽는다. 0을 반환하면 본문 끝(EOF).
    pub fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize, String> {
        if buf.is_empty() {
            return Ok(0);
        }
        let mut available: u32 = 0;
        let ok = unsafe { WinHttpQueryDataAvailable(self.request.0, &mut available) };
        if ok == 0 {
            let code = unsafe { GetLastError() };
            return Err(winhttp_error("응답 데이터를 기다리는 중 오류가 발생했습니다", code));
        }
        if available == 0 {
            return Ok(0);
        }
        let to_read = (available as usize)
            .min(buf.len())
            .min(u32::MAX as usize) as u32;
        let mut read: u32 = 0;
        let ok = unsafe {
            WinHttpReadData(
                self.request.0,
                buf.as_mut_ptr() as *mut c_void,
                to_read,
                &mut read,
            )
        };
        if ok == 0 {
            let code = unsafe { GetLastError() };
            return Err(winhttp_error("응답 데이터를 읽는 중 오류가 발생했습니다", code));
        }
        Ok(read as usize)
    }
}

struct HttpsUrl {
    host: String,
    port: u16,
    path: String,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn winhttp_error(context: &str, code: u32) -> String {
    format!("{context} (WinHTTP 오류 {code}).")
}

fn parse_https_url(url: &str) -> Result<HttpsUrl, String> {
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| "HTTPS URL만 허용됩니다.".to_string())?;
    if rest.is_empty() {
        return Err("URL에 호스트가 없습니다.".to_string());
    }
    if rest.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("URL에 허용되지 않는 공백/제어 문자가 있습니다.".to_string());
    }
    // 프래그먼트는 서버로 보내지 않는다.
    let rest = match rest.find('#') {
        Some(index) => &rest[..index],
        None => rest,
    };
    let (authority, path_part) = match rest.find(|c| c == '/' || c == '?') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, ""),
    };
    if authority.is_empty() {
        return Err("URL에 호스트가 없습니다.".to_string());
    }
    if authority.contains('@') {
        return Err("URL에 사용자 정보가 포함될 수 없습니다.".to_string());
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((host_part, port_part)) => {
            if host_part.is_empty() || port_part.is_empty() {
                return Err("URL의 호스트/포트 형식이 올바르지 않습니다.".to_string());
            }
            if !port_part.bytes().all(|b| b.is_ascii_digit()) {
                return Err("URL의 포트 형식이 올바르지 않습니다.".to_string());
            }
            let port: u16 = port_part
                .parse()
                .map_err(|_| "URL의 포트 번호가 범위를 벗어났습니다.".to_string())?;
            if port == 0 {
                return Err("URL의 포트 번호가 올바르지 않습니다.".to_string());
            }
            (host_part, port)
        }
        None => (authority, 443u16),
    };
    if host.is_empty() {
        return Err("URL에 호스트가 없습니다.".to_string());
    }
    if !host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
    {
        return Err("URL의 호스트 이름이 올바르지 않습니다.".to_string());
    }
    let path = if path_part.is_empty() {
        "/".to_string()
    } else if path_part.starts_with('?') {
        format!("/{path_part}")
    } else {
        path_part.to_string()
    };
    Ok(HttpsUrl {
        host: host.to_string(),
        port,
        path,
    })
}

fn open_session() -> Result<Handle, u32> {
    let agent = wide(concat!("ComportMonitorWidget/", env!("CARGO_PKG_VERSION")));
    let mut raw = unsafe {
        WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            ptr::null(),
            ptr::null(),
            0,
        )
    };
    if raw.is_null() {
        // 자동 프록시 설정이 지원되지 않는 이전 Windows에서는 기본 프록시로 폴백한다.
        raw = unsafe {
            WinHttpOpen(
                agent.as_ptr(),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                ptr::null(),
                ptr::null(),
                0,
            )
        };
    }
    if raw.is_null() {
        return Err(unsafe { GetLastError() });
    }
    let session = Handle(raw);
    unsafe {
        WinHttpSetTimeouts(
            session.0,
            RESOLVE_TIMEOUT_MS,
            CONNECT_TIMEOUT_MS,
            SEND_TIMEOUT_MS,
            RECEIVE_TIMEOUT_MS,
        );
        // HTTPS → HTTP 다운그레이드 차단 정책을 설정하지 못하면 요청을 진행하지 않는다(fail-closed).
        if let Err(code) = set_redirect_policy(session.0) {
            return Err(code);
        }
        // TLS 1.2 이상만 허용 (구형 TLS/SSL 다운그레이드 방지).
        // TLS 1.3 비트를 지원하지 않는 OS에서는 TLS 1.2만으로 다시 시도한다.
        let protocols: u32 =
            WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
        let ok = WinHttpSetOption(
            session.0,
            WINHTTP_OPTION_SECURE_PROTOCOLS,
            &protocols as *const u32 as *const c_void,
            std::mem::size_of::<u32>() as u32,
        );
        if ok == 0 {
            let tls12: u32 = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2;
            WinHttpSetOption(
                session.0,
                WINHTTP_OPTION_SECURE_PROTOCOLS,
                &tls12 as *const u32 as *const c_void,
                std::mem::size_of::<u32>() as u32,
            );
        }
    }
    Ok(session)
}

/// 리다이렉트 자동 추적(HTTPS → HTTPS만 허용) 정책을 설정한다.
/// 설정 실패 시 Win32 오류 코드를 반환한다(fail-closed).
fn set_redirect_policy(handle: HANDLE) -> Result<(), u32> {
    unsafe {
        let policy: u32 = WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP;
        if WinHttpSetOption(
            handle,
            WINHTTP_OPTION_REDIRECT_POLICY,
            &policy as *const u32 as *const c_void,
            std::mem::size_of::<u32>() as u32,
        ) == 0
        {
            return Err(GetLastError());
        }
        let max_redirects: u32 = MAX_REDIRECTS;
        if WinHttpSetOption(
            handle,
            WINHTTP_OPTION_MAX_HTTP_AUTOMATIC_REDIRECTS,
            &max_redirects as *const u32 as *const c_void,
            std::mem::size_of::<u32>() as u32,
        ) == 0
        {
            return Err(GetLastError());
        }
    }
    Ok(())
}

/// HTTPS GET 요청을 보내고 응답 헤더까지 받는다.
/// 상태 코드 확인은 호출자 책임이며, 네트워크/프로토콜 오류는 Err(String)으로 돌려준다.
pub fn get(url: &str, headers: &[(&str, &str)]) -> Result<Response, String> {
    let parsed = parse_https_url(url)?;

    for (name, value) in headers {
        if name.is_empty()
            || name.bytes().any(|b| b == b'\r' || b == b'\n' || b == b':')
            || value.bytes().any(|b| b == b'\r' || b == b'\n')
        {
            return Err("요청 헤더에 허용되지 않는 문자가 있습니다.".to_string());
        }
    }

    let session = open_session()
        .map_err(|code| winhttp_error("WinHTTP 세션을 초기화하지 못했습니다", code))?;

    let host_w = wide(&parsed.host);
    let raw_connect = unsafe { WinHttpConnect(session.0, host_w.as_ptr(), parsed.port, 0) };
    if raw_connect.is_null() {
        let code = unsafe { GetLastError() };
        return Err(winhttp_error("서버에 연결하지 못했습니다", code));
    }
    let connect = Handle(raw_connect);

    let verb_w = wide("GET");
    let path_w = wide(&parsed.path);
    let raw_request = unsafe {
        WinHttpOpenRequest(
            connect.0,
            verb_w.as_ptr(),
            path_w.as_ptr(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            WINHTTP_FLAG_SECURE,
        )
    };
    if raw_request.is_null() {
        let code = unsafe { GetLastError() };
        return Err(winhttp_error("HTTPS 요청을 만들지 못했습니다", code));
    }
    let request = Handle(raw_request);

    unsafe {
        WinHttpSetTimeouts(
            request.0,
            RESOLVE_TIMEOUT_MS,
            CONNECT_TIMEOUT_MS,
            SEND_TIMEOUT_MS,
            RECEIVE_TIMEOUT_MS,
        );
    }

    let header_text = {
        let mut text = String::new();
        for (name, value) in headers {
            text.push_str(name);
            text.push_str(": ");
            text.push_str(value);
            text.push_str("\r\n");
        }
        text
    };
    let header_w = if header_text.is_empty() {
        None
    } else {
        Some(wide(&header_text))
    };

    let send_ok = unsafe {
        WinHttpSendRequest(
            request.0,
            header_w.as_ref().map_or(ptr::null(), |h| h.as_ptr()),
            if header_w.is_some() { u32::MAX } else { 0 },
            ptr::null(),
            0,
            0,
            0,
        )
    };
    if send_ok == 0 {
        let code = unsafe { GetLastError() };
        return Err(winhttp_error("업데이트 요청을 전송하지 못했습니다", code));
    }

    let recv_ok = unsafe { WinHttpReceiveResponse(request.0, ptr::null_mut()) };
    if recv_ok == 0 {
        let code = unsafe { GetLastError() };
        return Err(winhttp_error("서버 응답을 받지 못했습니다", code));
    }

    let status = query_status(&request)
        .ok_or_else(|| winhttp_error("HTTP 상태 코드를 읽지 못했습니다", unsafe { GetLastError() }))?;
    let content_length = query_content_length(&request);

    Ok(Response {
        request,
        _connect: connect,
        _session: session,
        status,
        content_length,
    })
}

fn query_status(request: &Handle) -> Option<u32> {
    let mut value: u32 = 0;
    let mut len: u32 = std::mem::size_of::<u32>() as u32;
    let ok = unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            ptr::null(),
            &mut value as *mut u32 as *mut c_void,
            &mut len,
            ptr::null_mut(),
        )
    };
    if ok != 0 {
        Some(value)
    } else {
        None
    }
}

fn query_content_length(request: &Handle) -> Option<u64> {
    let mut value64: u64 = 0;
    let mut len64: u32 = std::mem::size_of::<u64>() as u32;
    let ok64 = unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER64,
            ptr::null(),
            &mut value64 as *mut u64 as *mut c_void,
            &mut len64,
            ptr::null_mut(),
        )
    };
    if ok64 != 0 && len64 as usize == std::mem::size_of::<u64>() {
        return Some(value64);
    }

    let mut value32: u32 = 0;
    let mut len32: u32 = std::mem::size_of::<u32>() as u32;
    let ok32 = unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
            ptr::null(),
            &mut value32 as *mut u32 as *mut c_void,
            &mut len32,
            ptr::null_mut(),
        )
    };
    if ok32 != 0 && len32 as usize == std::mem::size_of::<u32>() {
        return Some(value32 as u64);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_https_urls() {
        let parsed = parse_https_url(
            "https://github.com/murse2000/ComportMonitorWidget/releases/download/v1.0.0/ComportMonitorWidget.exe",
        )
        .unwrap();
        assert_eq!(parsed.host, "github.com");
        assert_eq!(parsed.port, 443);
        assert_eq!(
            parsed.path,
            "/murse2000/ComportMonitorWidget/releases/download/v1.0.0/ComportMonitorWidget.exe"
        );

        let parsed = parse_https_url("https://api.github.com/repos/a/b/releases/latest").unwrap();
        assert_eq!(parsed.host, "api.github.com");
        assert_eq!(parsed.path, "/repos/a/b/releases/latest");

        let parsed = parse_https_url("https://example.com:8443?x=1#frag").unwrap();
        assert_eq!(parsed.host, "example.com");
        assert_eq!(parsed.port, 8443);
        assert_eq!(parsed.path, "/?x=1");

        let parsed = parse_https_url("https://example.com").unwrap();
        assert_eq!(parsed.path, "/");
    }

    #[test]
    fn rejects_unsafe_or_malformed_urls() {
        assert!(parse_https_url("http://github.com/x").is_err());
        assert!(parse_https_url("https:///path").is_err());
        assert!(parse_https_url("https://user:pass@github.com/x").is_err());
        assert!(parse_https_url("https://github.com/a b").is_err());
        assert!(parse_https_url("https://github.com:0/x").is_err());
        assert!(parse_https_url("https://github.com:99999/x").is_err());
        assert!(parse_https_url("https://github.com:abc/x").is_err());
        assert!(parse_https_url("https://evil_host!/x").is_err());
        assert!(parse_https_url("").is_err());
    }
}
