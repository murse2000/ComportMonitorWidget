//! GitHub Releases 기반 자동 업데이트 백엔드.
//!
//! 모듈 경계:
//! - `Version`: 시맨틱 버전 파싱/비교
//! - `ReleaseInfo`: GitHub 최신 릴리스에서 추출한 업데이트 정보
//! - `check_latest` / `parse_release_json`: 최신 릴리스 조회
//! - `download_and_verify`: 다운로드 + SHA-256 + PE 버전 검증
//! - `prepare_install`: 설치 헬퍼 실행 및 ready 대기
//! - `run_install_helper`: `--apply-update <job>` 헬퍼 엔트리
//!
//! UI(`widget.rs`)는 이 모듈의 공개 API만 사용한다.

mod http;
mod install;
mod json;
mod pe;
mod sha256;

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub const REPOSITORY: &str = "murse2000/ComportMonitorWidget";
pub const ASSET_NAME: &str = "ComportMonitorWidget.exe";

/// 업데이트 파일 최대 허용 크기(100MB)
const MAX_UPDATE_SIZE: u64 = 100 * 1024 * 1024;
/// GitHub 릴리스 API 응답 최대 크기
const MAX_RELEASE_JSON_SIZE: usize = 4 * 1024 * 1024;
/// 다운로드 스트리밍 버퍼 크기
const DOWNLOAD_BUFFER_SIZE: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl Version {
    /// `v` 접두사(선택)와 엄격한 `X.Y.Z` 형식만 허용한다.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.strip_prefix('v').unwrap_or(text);
        let mut parts = text.split('.');
        let major = parse_version_part(parts.next()?)?;
        let minor = parse_version_part(parts.next()?)?;
        let patch = parse_version_part(parts.next()?)?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
        })
    }

    pub fn label(&self) -> String {
        format!("{}.{}.{}", self.major, self.minor, self.patch)
    }
}

fn parse_version_part(part: &str) -> Option<u32> {
    if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    part.parse::<u32>().ok()
}

#[derive(Debug, Clone)]
pub struct ReleaseInfo {
    pub tag: String,
    pub version: Version,
    pub name: String,
    pub body: String,
    #[allow(dead_code)]
    pub asset_name: String,
    pub asset_url: String,
    pub asset_size: u64,
    /// 64자리 소문자 16진수 SHA-256
    pub sha256: String,
}

#[derive(Debug, Clone)]
pub enum UpdateError {
    Network(String),
    InvalidResponse(String),
    HttpStatus(u32),
    Io(String),
    HashMismatch,
    VersionMismatch(String),
    Cancelled,
    Install(String),
}

impl std::fmt::Display for UpdateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UpdateError::Network(detail) => {
                write!(f, "업데이트 서버와 통신하지 못했습니다: {detail}")
            }
            UpdateError::InvalidResponse(detail) => {
                write!(f, "업데이트 정보가 올바르지 않습니다: {detail}")
            }
            UpdateError::HttpStatus(code) => write!(
                f,
                "업데이트 서버가 오류를 반환했습니다 (HTTP {code}). 잠시 후 다시 시도해 주세요."
            ),
            UpdateError::Io(detail) => {
                write!(f, "업데이트 파일을 처리하지 못했습니다: {detail}")
            }
            UpdateError::HashMismatch => write!(
                f,
                "다운로드한 업데이트 파일의 무결성 검증에 실패했습니다. 설치하지 않았습니다."
            ),
            UpdateError::VersionMismatch(detail) => {
                write!(f, "업데이트 실행 파일의 버전 검증에 실패했습니다: {detail}")
            }
            UpdateError::Cancelled => write!(f, "업데이트가 취소되었습니다."),
            UpdateError::Install(detail) => {
                write!(f, "업데이트 설치를 준비하지 못했습니다: {detail}")
            }
        }
    }
}

impl std::error::Error for UpdateError {}

pub fn current_version() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).unwrap_or(Version {
        major: 0,
        minor: 0,
        patch: 0,
    })
}

pub fn check_latest(current: &Version) -> Result<Option<ReleaseInfo>, UpdateError> {
    let url = format!("https://api.github.com/repos/{REPOSITORY}/releases/latest");
    let user_agent = format!("ComportMonitorWidget/{}", current_version().label());
    let headers = [
        ("User-Agent", user_agent.as_str()),
        ("Accept", "application/vnd.github+json"),
        ("X-GitHub-Api-Version", "2022-11-28"),
    ];

    let mut response = http::get(&url, &headers).map_err(UpdateError::Network)?;
    if response.status != 200 {
        return Err(UpdateError::HttpStatus(response.status));
    }
    let body = read_body_limited(&mut response, MAX_RELEASE_JSON_SIZE)?;
    let text = String::from_utf8(body).map_err(|_| {
        UpdateError::InvalidResponse("릴리스 응답 본문이 올바른 UTF-8이 아닙니다.".to_string())
    })?;
    parse_release_json(&text, current, ASSET_NAME)
}

fn read_body_limited(
    response: &mut http::Response,
    limit: usize,
) -> Result<Vec<u8>, UpdateError> {
    if let Some(length) = response.content_length {
        if length > limit as u64 {
            return Err(UpdateError::InvalidResponse(format!(
                "응답 본문 크기({length}바이트)가 허용 한도를 초과했습니다."
            )));
        }
    }
    let mut body = Vec::new();
    let mut buffer = [0u8; 16 * 1024];
    loop {
        let read = response
            .read_chunk(&mut buffer)
            .map_err(UpdateError::Network)?;
        if read == 0 {
            break;
        }
        if body.len().saturating_add(read) > limit {
            return Err(UpdateError::InvalidResponse(format!(
                "응답 본문이 허용 크기({limit}바이트)를 초과했습니다."
            )));
        }
        body.extend_from_slice(&buffer[..read]);
    }
    Ok(body)
}

/// GitHub 릴리스 JSON을 해석한다. 최신 버전이 아니거나 draft/prerelease이면 `Ok(None)`.
pub fn parse_release_json(
    json_text: &str,
    current: &Version,
    asset_name: &str,
) -> Result<Option<ReleaseInfo>, UpdateError> {
    let root = json::parse(json_text)
        .map_err(|e| UpdateError::InvalidResponse(format!("릴리스 JSON을 해석할 수 없습니다: {e}")))?;
    if !matches!(root, json::JsonValue::Object(_)) {
        return Err(UpdateError::InvalidResponse(
            "릴리스 JSON 최상위가 객체가 아닙니다.".to_string(),
        ));
    }

    // draft/prerelease 릴리스는 최신 릴리스가 아니다.
    for field in ["draft", "prerelease"] {
        match root.get(field) {
            None | Some(json::JsonValue::Null) => {}
            Some(json::JsonValue::Bool(true)) => return Ok(None),
            Some(json::JsonValue::Bool(false)) => {}
            Some(_) => {
                return Err(UpdateError::InvalidResponse(format!(
                    "릴리스의 {field} 값이 불리언이 아닙니다."
                )));
            }
        }
    }

    let tag = root
        .get("tag_name")
        .and_then(json::JsonValue::as_str)
        .ok_or_else(|| UpdateError::InvalidResponse("릴리스 태그(tag_name)가 없습니다.".to_string()))?;
    if !is_valid_release_tag(tag) {
        return Err(UpdateError::InvalidResponse(format!(
            "릴리스 태그 형식이 올바르지 않습니다: {tag}"
        )));
    }
    let version = Version::parse(tag).ok_or_else(|| {
        UpdateError::InvalidResponse(format!("릴리스 태그의 버전을 해석할 수 없습니다: {tag}"))
    })?;
    if version <= *current {
        return Ok(None);
    }

    let assets = root
        .get("assets")
        .and_then(json::JsonValue::as_array)
        .ok_or_else(|| UpdateError::InvalidResponse("릴리스 자산 목록(assets)이 없습니다.".to_string()))?;
    let asset = assets
        .iter()
        .find(|asset| asset.get("name").and_then(json::JsonValue::as_str) == Some(asset_name))
        .ok_or_else(|| {
            UpdateError::InvalidResponse(format!(
                "릴리스에서 업데이트 파일({asset_name})을 찾을 수 없습니다."
            ))
        })?;

    let digest = asset
        .get("digest")
        .and_then(json::JsonValue::as_str)
        .ok_or_else(|| {
            UpdateError::InvalidResponse("업데이트 파일의 검증 정보(digest)가 없습니다.".to_string())
        })?;
    let sha256 = digest
        .strip_prefix("sha256:")
        .and_then(sha256::normalize_sha256_hex)
        .ok_or_else(|| {
            UpdateError::InvalidResponse(
                "업데이트 파일의 검증 정보(digest) 형식이 올바르지 않습니다.".to_string(),
            )
        })?;

    let asset_size = asset.get("size").and_then(json::JsonValue::as_u64).ok_or_else(|| {
        UpdateError::InvalidResponse("업데이트 파일 크기(size) 정보가 없거나 올바르지 않습니다.".to_string())
    })?;
    if asset_size == 0 || asset_size > MAX_UPDATE_SIZE {
        return Err(UpdateError::InvalidResponse(format!(
            "업데이트 파일 크기({asset_size}바이트)가 허용 범위를 벗어났습니다."
        )));
    }

    let asset_url = asset
        .get("browser_download_url")
        .and_then(json::JsonValue::as_str)
        .ok_or_else(|| UpdateError::InvalidResponse("업데이트 파일 다운로드 주소가 없습니다.".to_string()))?;
    if !is_allowed_download_url(asset_url) {
        return Err(UpdateError::InvalidResponse(format!(
            "업데이트 파일 다운로드 주소가 허용되지 않습니다: {asset_url}"
        )));
    }

    let name = optional_string(&root, "name");
    let body = optional_string(&root, "body");

    Ok(Some(ReleaseInfo {
        tag: tag.to_string(),
        version,
        name,
        body,
        asset_name: asset_name.to_string(),
        asset_url: asset_url.to_string(),
        asset_size,
        sha256,
    }))
}

fn optional_string(value: &json::JsonValue, key: &str) -> String {
    match value.get(key) {
        Some(json::JsonValue::String(text)) => text.clone(),
        _ => String::new(),
    }
}

/// `^v[0-9]+\.[0-9]+\.[0-9]+$` (ASCII 숫자만)
fn is_valid_release_tag(tag: &str) -> bool {
    let Some(rest) = tag.strip_prefix('v') else {
        return false;
    };
    let mut parts = rest.split('.');
    for _ in 0..3 {
        let Some(part) = parts.next() else {
            return false;
        };
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
    }
    parts.next().is_none()
}

/// 다운로드 URL은 `https://github.com/`으로 시작하는 https만 허용한다.
fn is_allowed_download_url(url: &str) -> bool {
    const PREFIX: &str = "https://github.com/";
    if !url.starts_with(PREFIX) || url.len() <= PREFIX.len() {
        return false;
    }
    // 공백/제어문자/역슬래시/비ASCII 문자를 거부한다.
    url.bytes()
        .all(|b| (0x21..=0x7E).contains(&b) && b != b'\\')
}

fn validate_release_for_download(release: &ReleaseInfo) -> Result<(), UpdateError> {
    if !sha256::is_valid_sha256_hex(&release.sha256) {
        return Err(UpdateError::InvalidResponse(
            "업데이트 정보의 SHA-256 해시가 올바르지 않습니다.".to_string(),
        ));
    }
    if release.asset_size == 0 || release.asset_size > MAX_UPDATE_SIZE {
        return Err(UpdateError::InvalidResponse(format!(
            "업데이트 파일 크기({}바이트)가 허용 범위를 벗어났습니다.",
            release.asset_size
        )));
    }
    if !is_allowed_download_url(&release.asset_url) {
        return Err(UpdateError::InvalidResponse(
            "업데이트 파일 다운로드 주소가 허용되지 않습니다.".to_string(),
        ));
    }
    Ok(())
}

/// 실패 시 생성한 임시 폴더를 정리하는 가드.
struct DirCleanupGuard {
    path: Option<PathBuf>,
}

impl DirCleanupGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for DirCleanupGuard {
    fn drop(&mut self) {
        if let Some(path) = &self.path {
            let _ = fs::remove_dir_all(path);
        }
    }
}

pub fn download_and_verify(
    release: &ReleaseInfo,
    progress: &mut dyn FnMut(u64, u64),
    cancel: &AtomicBool,
) -> Result<PathBuf, UpdateError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(UpdateError::Cancelled);
    }
    validate_release_for_download(release)?;

    let local_app_data = std::env::var_os("LOCALAPPDATA")
        .filter(|value| !value.is_empty())
        .ok_or_else(|| UpdateError::Io("LOCALAPPDATA 경로를 찾을 수 없습니다.".to_string()))?;
    let update_dir = PathBuf::from(local_app_data)
        .join("ComportMonitorWidget")
        .join("updates")
        .join(sha256::generate_guid_hex());
    if let Err(e) = fs::create_dir_all(&update_dir) {
        let _ = fs::remove_dir_all(&update_dir);
        return Err(UpdateError::Io(format!(
            "업데이트 폴더를 만들지 못했습니다: {e}"
        )));
    }
    let mut cleanup = DirCleanupGuard::new(update_dir.clone());
    let target_path = update_dir.join(ASSET_NAME);

    download_into(release, &target_path, progress, cancel)?;

    cleanup.disarm();
    Ok(target_path)
}

fn download_into(
    release: &ReleaseInfo,
    target_path: &Path,
    progress: &mut dyn FnMut(u64, u64),
    cancel: &AtomicBool,
) -> Result<(), UpdateError> {
    let mut response = http::get(&release.asset_url, &[]).map_err(UpdateError::Network)?;
    if response.status != 200 {
        return Err(UpdateError::HttpStatus(response.status));
    }
    let content_length = response.content_length;
    if let Some(length) = content_length {
        if length > MAX_UPDATE_SIZE {
            return Err(UpdateError::InvalidResponse(format!(
                "업데이트 파일 크기({length}바이트)가 허용 한도(100MB)를 초과했습니다."
            )));
        }
        if length != release.asset_size {
            return Err(UpdateError::InvalidResponse(format!(
                "서버가 알린 파일 크기({length}바이트)가 릴리스 정보({}바이트)와 다릅니다.",
                release.asset_size
            )));
        }
    }
    let total = content_length.unwrap_or(0);

    let mut file = File::create(target_path)
        .map_err(|e| UpdateError::Io(format!("업데이트 파일을 만들지 못했습니다: {e}")))?;
    progress(0, total);

    let mut buffer = vec![0u8; DOWNLOAD_BUFFER_SIZE];
    let mut downloaded: u64 = 0;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(UpdateError::Cancelled);
        }
        let read = response
            .read_chunk(&mut buffer)
            .map_err(UpdateError::Network)?;
        if read == 0 {
            break;
        }
        downloaded = downloaded.checked_add(read as u64).ok_or_else(|| {
            UpdateError::InvalidResponse("업데이트 파일 크기가 너무 큽니다.".to_string())
        })?;
        if downloaded > MAX_UPDATE_SIZE {
            return Err(UpdateError::InvalidResponse(
                "업데이트 파일 크기가 허용 한도(100MB)를 초과했습니다.".to_string(),
            ));
        }
        if downloaded > release.asset_size {
            return Err(UpdateError::InvalidResponse(format!(
                "다운로드한 파일 크기가 릴리스 정보({}바이트)를 초과했습니다.",
                release.asset_size
            )));
        }
        if let Some(length) = content_length {
            if downloaded > length {
                return Err(UpdateError::InvalidResponse(format!(
                    "다운로드한 파일 크기가 Content-Length({length}바이트)를 초과했습니다."
                )));
            }
        }
        file.write_all(&buffer[..read])
            .map_err(|e| UpdateError::Io(format!("업데이트 파일을 쓰지 못했습니다: {e}")))?;
        progress(downloaded, total);
        if cancel.load(Ordering::Relaxed) {
            return Err(UpdateError::Cancelled);
        }
    }
    drop(file);

    if cancel.load(Ordering::Relaxed) {
        return Err(UpdateError::Cancelled);
    }
    if downloaded != release.asset_size {
        return Err(UpdateError::InvalidResponse(format!(
            "다운로드한 파일 크기({downloaded}바이트)가 릴리스 정보({}바이트)와 다릅니다.",
            release.asset_size
        )));
    }
    if let Some(length) = content_length {
        if downloaded != length {
            return Err(UpdateError::InvalidResponse(format!(
                "다운로드한 파일 크기({downloaded}바이트)가 Content-Length({length}바이트)와 다릅니다."
            )));
        }
    }

    // SHA-256 검증 (대소문자 무시)
    let actual_hash = sha256::sha256_file_hex(target_path)
        .map_err(|e| UpdateError::Io(format!("업데이트 파일의 SHA-256을 계산하지 못했습니다: {e}")))?;
    if !sha256::hash_matches(&actual_hash, &release.sha256) {
        return Err(UpdateError::HashMismatch);
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(UpdateError::Cancelled);
    }

    // PE 시그니처 및 파일 버전 리소스 검증
    pe::verify_pe_version(target_path, &release.version)?;
    if cancel.load(Ordering::Relaxed) {
        return Err(UpdateError::Cancelled);
    }
    Ok(())
}

pub fn prepare_install(
    release: &ReleaseInfo,
    downloaded_exe: &Path,
    target_exe: &Path,
) -> Result<(), UpdateError> {
    install::prepare_install_impl(release, downloaded_exe, target_exe)
}

pub fn run_install_helper(job_path: &OsStr) -> i32 {
    install::run_install_helper_impl(job_path)
}

/// 지난 업데이트가 남긴 작업 폴더를 정리하고, 복구/실패 흔적이 있으면 안내 문구를 반환한다.
pub fn cleanup_update_dirs() -> Option<String> {
    let local_app_data = std::env::var_os("LOCALAPPDATA")?;
    if local_app_data.is_empty() {
        return None;
    }
    let root = PathBuf::from(local_app_data)
        .join("ComportMonitorWidget")
        .join("updates");
    let entries = fs::read_dir(&root).ok()?;
    let mut recovered = false;
    let mut failed = false;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.len() != 32
            || !name
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            continue;
        }
        if path.join("recovered").exists() {
            recovered = true;
        }
        if path.join("helper-error").exists() {
            failed = true;
        }
        let _ = fs::remove_dir_all(&path);
    }
    if recovered {
        Some("이전 업데이트가 실패해 기존 버전으로 복구되었습니다.".to_string())
    } else if failed {
        Some("지난 업데이트 설치에 실패해 기존 버전을 유지하고 있습니다.".to_string())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    const VALID_HASH: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    const VALID_URL: &str = "https://github.com/murse2000/ComportMonitorWidget/releases/download/v2.0.0/ComportMonitorWidget.exe";

    fn v(major: u32, minor: u32, patch: u32) -> Version {
        Version {
            major,
            minor,
            patch,
        }
    }

    fn release_json_with(tag: &str, asset_json: &str) -> String {
        format!(
            r#"{{
                "tag_name": "{tag}",
                "name": "릴리스 {tag}",
                "body": "변경 내용",
                "draft": false,
                "prerelease": false,
                "assets": [{asset_json}]
            }}"#
        )
    }

    fn valid_asset() -> String {
        format!(
            r#"{{
                "name": "ComportMonitorWidget.exe",
                "size": 12345,
                "digest": "sha256:{VALID_HASH}",
                "browser_download_url": "{VALID_URL}"
            }}"#
        )
    }

    // ------------------------------------------------------------------
    // Version
    // ------------------------------------------------------------------

    #[test]
    fn version_parse_accepts_strict_forms() {
        assert_eq!(Version::parse("1.2.3"), Some(v(1, 2, 3)));
        assert_eq!(Version::parse("v1.2.3"), Some(v(1, 2, 3)));
        assert_eq!(Version::parse("0.0.0"), Some(v(0, 0, 0)));
        assert_eq!(Version::parse("v10.20.30"), Some(v(10, 20, 30)));
        assert_eq!(
            Version::parse("4294967295.0.1"),
            Some(v(u32::MAX, 0, 1))
        );
        assert_eq!(Version::parse("v01.002.0003"), Some(v(1, 2, 3)));
    }

    #[test]
    fn version_parse_rejects_invalid_forms() {
        for text in [
            "",
            "v",
            "1",
            "1.2",
            "1.2.3.4",
            "v1.2",
            "v1.2.3.4",
            "1.2.x",
            "1..2",
            ".1.2",
            "1.2.",
            " 1.2.3",
            "1.2.3 ",
            "1.2.3-beta",
            "1.2.3+build",
            "V1.2.3",
            "vv1.2.3",
            "-1.2.3",
            "+1.2.3",
            "1.2.-3",
            "4294967296.0.0",
            "1.2.３", // 전각 숫자
            "１.2.3",
        ] {
            assert_eq!(Version::parse(text), None, "should reject {text:?}");
        }
    }

    #[test]
    fn version_compare_and_label() {
        assert!(v(1, 2, 3) < v(1, 2, 10));
        assert!(v(1, 2, 3) < v(1, 3, 0));
        assert!(v(1, 9, 9) < v(2, 0, 0));
        assert!(v(2, 0, 0) > v(1, 99, 99));
        assert_eq!(v(1, 2, 3), v(1, 2, 3));
        assert_eq!(v(1, 2, 3).cmp(&v(1, 2, 3)), std::cmp::Ordering::Equal);
        assert_eq!(v(1, 2, 3).label(), "1.2.3");
        assert_eq!(v(0, 10, 20).label(), "0.10.20");
    }

    #[test]
    fn current_version_matches_package_version() {
        let current = current_version();
        assert_eq!(current.label(), env!("CARGO_PKG_VERSION"));
        assert_eq!(current, Version::parse(env!("CARGO_PKG_VERSION")).unwrap());
    }

    // ------------------------------------------------------------------
    // 태그/URL 규칙
    // ------------------------------------------------------------------

    #[test]
    fn release_tag_validation() {
        for tag in ["v1.0.0", "v0.0.1", "v10.20.30", "v01.02.03"] {
            assert!(is_valid_release_tag(tag), "should accept {tag}");
        }
        for tag in [
            "1.0.0",
            "V1.0.0",
            "v1.0",
            "v1.0.0.0",
            "v1.0.0-beta",
            "v1.0.0 ",
            " v1.0.0",
            "v1..0",
            "v",
            "v1.0.x",
            "v１.0.0",
        ] {
            assert!(!is_valid_release_tag(tag), "should reject {tag}");
        }
    }

    #[test]
    fn download_url_validation() {
        assert!(is_allowed_download_url(VALID_URL));
        assert!(is_allowed_download_url(
            "https://github.com/murse2000/ComportMonitorWidget/releases/download/v2.0.0/ComportMonitorWidget.exe?x=1"
        ));
        for url in [
            "http://github.com/murse2000/ComportMonitorWidget/releases/download/v2.0.0/ComportMonitorWidget.exe",
            "https://evil.com/ComportMonitorWidget.exe",
            "https://github.com.evil.com/ComportMonitorWidget.exe",
            "https://github.com/",
            "https://github.com",
            "https://github.com/a b",
            "https://github.com/a\\b",
            "https://github.com/한글",
            "HTTPS://github.com/a/b",
            "ftp://github.com/a/b",
            "",
        ] {
            assert!(!is_allowed_download_url(url), "should reject {url:?}");
        }
    }

    // ------------------------------------------------------------------
    // 릴리스 JSON 파싱
    // ------------------------------------------------------------------

    #[test]
    fn parses_newer_release() {
        let json_text = release_json_with("v2.0.0", &valid_asset());
        let release = parse_release_json(&json_text, &v(1, 0, 0), ASSET_NAME)
            .unwrap()
            .unwrap();
        assert_eq!(release.tag, "v2.0.0");
        assert_eq!(release.version, v(2, 0, 0));
        assert_eq!(release.name, "릴리스 v2.0.0");
        assert_eq!(release.body, "변경 내용");
        assert_eq!(release.asset_name, ASSET_NAME);
        assert_eq!(release.asset_url, VALID_URL);
        assert_eq!(release.asset_size, 12345);
        assert_eq!(release.sha256, VALID_HASH);
    }

    #[test]
    fn digest_is_normalized_to_lowercase() {
        let asset = valid_asset().replace(VALID_HASH, &VALID_HASH.to_uppercase());
        let json_text = release_json_with("v2.0.0", &asset);
        let release = parse_release_json(&json_text, &v(1, 0, 0), ASSET_NAME)
            .unwrap()
            .unwrap();
        assert_eq!(release.sha256, VALID_HASH);
    }

    #[test]
    fn same_or_older_version_returns_none() {
        let json_text = release_json_with("v1.0.0", &valid_asset());
        assert!(parse_release_json(&json_text, &v(1, 0, 0), ASSET_NAME)
            .unwrap()
            .is_none());

        let json_text = release_json_with("v0.9.9", &valid_asset());
        assert!(parse_release_json(&json_text, &v(1, 0, 0), ASSET_NAME)
            .unwrap()
            .is_none());

        // 구버전 릴리스는 자산이 없어도 None으로 조기 반환한다.
        let json_text = format!(
            r#"{{"tag_name":"v0.9.9","draft":false,"prerelease":false,"assets":[]}}"#
        );
        assert!(parse_release_json(&json_text, &v(1, 0, 0), ASSET_NAME)
            .unwrap()
            .is_none());

        let json_text = release_json_with("v1.0.1", &valid_asset());
        assert!(parse_release_json(&json_text, &v(1, 0, 0), ASSET_NAME)
            .unwrap()
            .is_some());
    }

    #[test]
    fn draft_and_prerelease_are_ignored() {
        let draft = format!(
            r#"{{"tag_name":"v9.0.0","draft":true,"prerelease":false,"assets":[{}]}}"#,
            valid_asset()
        );
        assert!(parse_release_json(&draft, &v(1, 0, 0), ASSET_NAME)
            .unwrap()
            .is_none());

        let prerelease = format!(
            r#"{{"tag_name":"v9.0.0","draft":false,"prerelease":true,"assets":[{}]}}"#,
            valid_asset()
        );
        assert!(parse_release_json(&prerelease, &v(1, 0, 0), ASSET_NAME)
            .unwrap()
            .is_none());

        // 잘못된 boolean 타입은 InvalidResponse
        let bad = format!(
            r#"{{"tag_name":"v9.0.0","draft":"yes","assets":[{}]}}"#,
            valid_asset()
        );
        let err = parse_release_json(&bad, &v(1, 0, 0), ASSET_NAME).unwrap_err();
        assert!(matches!(err, UpdateError::InvalidResponse(_)));

        // draft/prerelease가 없어도 false로 간주
        let absent = format!(
            r#"{{"tag_name":"v9.0.0","assets":[{}]}}"#,
            valid_asset()
        );
        assert!(parse_release_json(&absent, &v(1, 0, 0), ASSET_NAME)
            .unwrap()
            .is_some());
    }

    #[test]
    fn invalid_tag_returns_invalid_response() {
        for tag in ["2.0.0", "v2.0", "v2.0.0-beta", "V2.0.0", "v2.0.0.1", "release-2.0.0"] {
            let json_text = release_json_with(tag, &valid_asset());
            let err = parse_release_json(&json_text, &v(1, 0, 0), ASSET_NAME).unwrap_err();
            assert!(matches!(err, UpdateError::InvalidResponse(_)), "tag {tag}");
        }

        // tag_name 누락/비문자열/숫자 범위 초과
        for json_text in [
            format!(r#"{{"assets":[{}]}}"#, valid_asset()),
            format!(r#"{{"tag_name":123,"assets":[{}]}}"#, valid_asset()),
            format!(r#"{{"tag_name":"v99999999999.0.0","assets":[{}]}}"#, valid_asset()),
        ] {
            let err = parse_release_json(&json_text, &v(1, 0, 0), ASSET_NAME).unwrap_err();
            assert!(matches!(err, UpdateError::InvalidResponse(_)));
        }
    }

    #[test]
    fn missing_or_invalid_digest_returns_invalid_response() {
        let base = valid_asset();

        // digest 필드 자체가 없음
        let asset = format!(
            r#"{{"name":"ComportMonitorWidget.exe","size":12345,"browser_download_url":"{VALID_URL}"}}"#
        );
        let err = parse_release_json(&release_json_with("v2.0.0", &asset), &v(1, 0, 0), ASSET_NAME)
            .unwrap_err();
        assert!(matches!(err, UpdateError::InvalidResponse(_)));

        // digest null
        let asset = base.replace(&format!(r#""sha256:{VALID_HASH}""#), "null");
        let err = parse_release_json(&release_json_with("v2.0.0", &asset), &v(1, 0, 0), ASSET_NAME)
            .unwrap_err();
        assert!(matches!(err, UpdateError::InvalidResponse(_)));

        // 잘못된 형식들
        for bad_digest in [
            format!("sha256:{}", &VALID_HASH[..63]),
            format!("sha256:{}0", VALID_HASH),
            format!("sha512:{VALID_HASH}"),
            format!("SHA256:{VALID_HASH}"),
            format!("sha256:{}", "g".repeat(64)),
        ] {
            let asset = base.replace(&format!(r#""sha256:{VALID_HASH}""#), &format!(r#""{bad_digest}""#));
            let err = parse_release_json(&release_json_with("v2.0.0", &asset), &v(1, 0, 0), ASSET_NAME)
                .unwrap_err();
            assert!(matches!(err, UpdateError::InvalidResponse(_)), "digest {bad_digest}");
        }
    }

    #[test]
    fn missing_or_wrong_asset_returns_invalid_response() {
        // assets 비어 있음
        let json_text = format!(r#"{{"tag_name":"v2.0.0","draft":false,"prerelease":false,"assets":[]}}"#);
        let err = parse_release_json(&json_text, &v(1, 0, 0), ASSET_NAME).unwrap_err();
        assert!(matches!(err, UpdateError::InvalidResponse(_)));

        // 이름이 다른 자산만 존재
        let asset = valid_asset().replace("ComportMonitorWidget.exe", "Other.exe");
        let err = parse_release_json(&release_json_with("v2.0.0", &asset), &v(1, 0, 0), ASSET_NAME)
            .unwrap_err();
        assert!(matches!(err, UpdateError::InvalidResponse(_)));

        // assets 필드 없음/배열 아님
        for json_text in [
            r#"{"tag_name":"v2.0.0","draft":false,"prerelease":false}"#.to_string(),
            r#"{"tag_name":"v2.0.0","draft":false,"prerelease":false,"assets":{}}"#.to_string(),
        ] {
            let err = parse_release_json(&json_text, &v(1, 0, 0), ASSET_NAME).unwrap_err();
            assert!(matches!(err, UpdateError::InvalidResponse(_)));
        }
    }

    #[test]
    fn selects_matching_asset_among_many() {
        let other = r#"{"name":"notes.txt","size":10,"digest":"sha256:0000000000000000000000000000000000000000000000000000000000000000","browser_download_url":"https://github.com/other/notes.txt"}"#;
        let json_text = release_json_with("v2.0.0", &format!("{other},{}", valid_asset()));
        let release = parse_release_json(&json_text, &v(1, 0, 0), ASSET_NAME)
            .unwrap()
            .unwrap();
        assert_eq!(release.asset_url, VALID_URL);
        assert_eq!(release.asset_size, 12345);
    }

    #[test]
    fn invalid_download_url_returns_invalid_response() {
        for bad_url in [
            "http://github.com/murse2000/ComportMonitorWidget/releases/download/v2.0.0/ComportMonitorWidget.exe",
            "https://evil.example/ComportMonitorWidget.exe",
            "https://github.com.evil.example/ComportMonitorWidget.exe",
            "file:///C:/Windows/System32/cmd.exe",
        ] {
            let asset = valid_asset().replace(VALID_URL, bad_url);
            let err = parse_release_json(&release_json_with("v2.0.0", &asset), &v(1, 0, 0), ASSET_NAME)
                .unwrap_err();
            assert!(matches!(err, UpdateError::InvalidResponse(_)), "url {bad_url}");
        }

        // URL 누락/비문자열
        let asset = format!(
            r#"{{"name":"ComportMonitorWidget.exe","size":12345,"digest":"sha256:{VALID_HASH}"}}"#
        );
        let err = parse_release_json(&release_json_with("v2.0.0", &asset), &v(1, 0, 0), ASSET_NAME)
            .unwrap_err();
        assert!(matches!(err, UpdateError::InvalidResponse(_)));
    }

    #[test]
    fn invalid_asset_size_returns_invalid_response() {
        for bad_size in [
            "0".to_string(),
            (MAX_UPDATE_SIZE + 1).to_string(),
            "999999999999".to_string(),
            "-1".to_string(),
            "12.5".to_string(),
            "\"12345\"".to_string(),
        ] {
            let asset = valid_asset().replace("\"size\": 12345", &format!("\"size\": {bad_size}"));
            let err = parse_release_json(&release_json_with("v2.0.0", &asset), &v(1, 0, 0), ASSET_NAME)
                .unwrap_err();
            assert!(matches!(err, UpdateError::InvalidResponse(_)), "size {bad_size}");
        }

        // 최대 크기 경계는 허용
        let asset = valid_asset().replace(
            "\"size\": 12345",
            &format!("\"size\": {MAX_UPDATE_SIZE}"),
        );
        let release = parse_release_json(&release_json_with("v2.0.0", &asset), &v(1, 0, 0), ASSET_NAME)
            .unwrap()
            .unwrap();
        assert_eq!(release.asset_size, MAX_UPDATE_SIZE);
    }

    #[test]
    fn missing_or_null_name_and_body_become_empty_strings() {
        let json_text = format!(
            r#"{{"tag_name":"v2.0.0","name":null,"body":null,"draft":false,"prerelease":false,"assets":[{}]}}"#,
            valid_asset()
        );
        let release = parse_release_json(&json_text, &v(1, 0, 0), ASSET_NAME)
            .unwrap()
            .unwrap();
        assert_eq!(release.name, "");
        assert_eq!(release.body, "");

        let json_text = format!(
            r#"{{"tag_name":"v2.0.0","draft":false,"prerelease":false,"assets":[{}]}}"#,
            valid_asset()
        );
        let release = parse_release_json(&json_text, &v(1, 0, 0), ASSET_NAME)
            .unwrap()
            .unwrap();
        assert_eq!(release.name, "");
        assert_eq!(release.body, "");

        // 숫자 등 다른 타입도 빈 문자열 처리
        let json_text = format!(
            r#"{{"tag_name":"v2.0.0","name":123,"body":["x"],"draft":false,"prerelease":false,"assets":[{}]}}"#,
            valid_asset()
        );
        let release = parse_release_json(&json_text, &v(1, 0, 0), ASSET_NAME)
            .unwrap()
            .unwrap();
        assert_eq!(release.name, "");
        assert_eq!(release.body, "");
    }

    #[test]
    fn parses_unicode_escaped_release_fields() {
        let json_text = format!(
            r#"{{
                "tag_name": "v2.0.0",
                "name": "\uD55C\uAE00 \uD83D\uDE00",
                "body": "\uC5C5\uB370\uC774\uD2B8\n- \uC218\uC815",
                "draft": false,
                "prerelease": false,
                "assets": [{}]
            }}"#,
            valid_asset()
        );
        let release = parse_release_json(&json_text, &v(1, 0, 0), ASSET_NAME)
            .unwrap()
            .unwrap();
        assert_eq!(release.name, "한글 😀");
        assert_eq!(release.body, "업데이트\n- 수정");
    }

    #[test]
    fn malformed_release_json_returns_invalid_response() {
        for json_text in [
            "",
            "not json",
            "[]",
            "null",
            "{}",
            r#"{"tag_name":"v2.0.0","assets":[]"#,
        ] {
            let err = parse_release_json(json_text, &v(1, 0, 0), ASSET_NAME).unwrap_err();
            assert!(matches!(err, UpdateError::InvalidResponse(_)), "json {json_text:?}");
        }
    }

    // ------------------------------------------------------------------
    // 다운로드 사전 검증 / 취소
    // ------------------------------------------------------------------

    fn sample_release() -> ReleaseInfo {
        ReleaseInfo {
            tag: "v2.0.0".to_string(),
            version: v(2, 0, 0),
            name: "업데이트".to_string(),
            body: "변경 내용".to_string(),
            asset_name: ASSET_NAME.to_string(),
            asset_url: VALID_URL.to_string(),
            asset_size: 12345,
            sha256: VALID_HASH.to_string(),
        }
    }

    #[test]
    fn download_rejects_invalid_release_metadata_before_network() {
        let mut release = sample_release();
        release.sha256 = "bad".to_string();
        let mut progress = |_: u64, _: u64| {};
        let cancel = AtomicBool::new(false);
        assert!(matches!(
            download_and_verify(&release, &mut progress, &cancel),
            Err(UpdateError::InvalidResponse(_))
        ));

        let mut release = sample_release();
        release.asset_url = "http://github.com/x".to_string();
        assert!(matches!(
            download_and_verify(&release, &mut progress, &cancel),
            Err(UpdateError::InvalidResponse(_))
        ));

        let mut release = sample_release();
        release.asset_size = MAX_UPDATE_SIZE + 1;
        assert!(matches!(
            download_and_verify(&release, &mut progress, &cancel),
            Err(UpdateError::InvalidResponse(_))
        ));
    }

    #[test]
    fn download_returns_cancelled_without_network_when_pre_cancelled() {
        let release = sample_release();
        let mut progress = |_: u64, _: u64| {};
        let cancel = AtomicBool::new(true);
        assert!(matches!(
            download_and_verify(&release, &mut progress, &cancel),
            Err(UpdateError::Cancelled)
        ));
    }

    // ------------------------------------------------------------------
    // 오류 표시
    // ------------------------------------------------------------------

    #[test]
    fn error_display_messages_are_korean_and_include_cause() {
        assert!(UpdateError::Network("연결 실패".into())
            .to_string()
            .contains("연결 실패"));
        assert!(UpdateError::InvalidResponse("태그 오류".into())
            .to_string()
            .contains("태그 오류"));
        assert!(UpdateError::HttpStatus(404).to_string().contains("404"));
        assert!(UpdateError::Io("쓰기 실패".into())
            .to_string()
            .contains("쓰기 실패"));
        assert!(UpdateError::HashMismatch.to_string().contains("검증"));
        assert!(UpdateError::VersionMismatch("1.0.0 != 2.0.0".into())
            .to_string()
            .contains("1.0.0 != 2.0.0"));
        assert!(UpdateError::Cancelled.to_string().contains("취소"));
        assert!(UpdateError::Install("권한 없음".into())
            .to_string()
            .contains("권한 없음"));
    }
}
