//! 설치 준비(`--apply-update` 헬퍼 실행)와 헬퍼 본체 구현.
//!
//! 헬퍼는 UI 없이 동작하며 오류를 `Result`로 처리해 `helper-error` 파일과 종료 코드로 남긴다.
//! (릴리스 프로필은 `panic = "abort"`이므로 예기치 않은 abort는 부모가 종료 코드로 감지한다.)

use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_INVALID_PARAMETER, FILETIME, GENERIC_WRITE, HANDLE,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{
    CopyFileW, MoveFileExW, ReplaceFileW, DELETE, FILE_FLAG_DELETE_ON_CLOSE,
    MOVEFILE_REPLACE_EXISTING,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetProcessTimes, OpenProcess, WaitForSingleObject,
    CREATE_NO_WINDOW, DETACHED_PROCESS, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
};

use super::json::{self, JsonNumber, JsonValue};
use super::sha256;
use super::{ReleaseInfo, UpdateError, ASSET_NAME};

const HELPER_WAIT_TIMEOUT: Duration = Duration::from_secs(30);
const PARENT_WAIT_TIMEOUT_MS: u32 = 30_000;
const READY_POLL_INTERVAL: Duration = Duration::from_millis(50);
const MARKER_FILES: [&str; 4] = ["ready", "installed", "recovered", "helper-error"];

/// 업데이트 작업 파일(`job.json`) 내용.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallJob {
    pub target: String,
    pub source: String,
    pub sha256: String,
    pub parent_pid: u32,
    pub parent_started_ticks: u64,
}

impl InstallJob {
    pub fn to_json(&self) -> String {
        let value = JsonValue::Object(vec![
            (
                "target".to_string(),
                JsonValue::String(self.target.clone()),
            ),
            (
                "source".to_string(),
                JsonValue::String(self.source.clone()),
            ),
            (
                "sha256".to_string(),
                JsonValue::String(self.sha256.clone()),
            ),
            (
                "parent_pid".to_string(),
                JsonValue::Number(JsonNumber::Uint(self.parent_pid as u64)),
            ),
            (
                "parent_started_ticks".to_string(),
                JsonValue::Number(JsonNumber::Uint(self.parent_started_ticks)),
            ),
        ]);
        value.to_json_string()
    }

    pub fn from_json(text: &str) -> Result<Self, String> {
        let value = json::parse(text)
            .map_err(|e| format!("작업 파일(JSON)을 해석할 수 없습니다: {e}"))?;
        if !matches!(value, JsonValue::Object(_)) {
            return Err("작업 파일 최상위가 JSON 객체가 아닙니다.".to_string());
        }

        let target = required_string(&value, "target")?;
        let source = required_string(&value, "source")?;
        let sha256_raw = required_string(&value, "sha256")?;
        let sha256 = sha256::normalize_sha256_hex(&sha256_raw)
            .ok_or_else(|| "작업 파일의 sha256 값이 64자리 16진수가 아닙니다.".to_string())?;
        if target.is_empty() || source.is_empty() {
            return Err("작업 파일의 경로가 비어 있습니다.".to_string());
        }

        let parent_pid_raw = required_u64(&value, "parent_pid")?;
        if parent_pid_raw == 0 || parent_pid_raw > u32::MAX as u64 {
            return Err("작업 파일의 parent_pid 값이 올바르지 않습니다.".to_string());
        }
        let parent_started_ticks = required_u64(&value, "parent_started_ticks")?;
        if parent_started_ticks == 0 {
            return Err("작업 파일의 parent_started_ticks 값이 올바르지 않습니다.".to_string());
        }

        Ok(Self {
            target,
            source,
            sha256,
            parent_pid: parent_pid_raw as u32,
            parent_started_ticks,
        })
    }
}

fn required_string(value: &JsonValue, key: &str) -> Result<String, String> {
    match value.get(key) {
        Some(JsonValue::String(text)) => Ok(text.clone()),
        Some(_) => Err(format!("작업 파일의 {key} 값이 문자열이 아닙니다.")),
        None => Err(format!("작업 파일에 {key} 값이 없습니다.")),
    }
}

fn required_u64(value: &JsonValue, key: &str) -> Result<u64, String> {
    match value.get(key) {
        Some(JsonValue::Number(_)) => value
            .get(key)
            .and_then(JsonValue::as_u64)
            .ok_or_else(|| format!("작업 파일의 {key} 값이 음수가 아닌 정수가 아닙니다.")),
        Some(_) => Err(format!("작업 파일의 {key} 값이 숫자가 아닙니다.")),
        None => Err(format!("작업 파일에 {key} 값이 없습니다.")),
    }
}

fn to_wide(path: &Path) -> Vec<u16> {
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn process_creation_ticks(handle: HANDLE) -> Option<u64> {
    let mut creation = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut exit = creation;
    let mut kernel = creation;
    let mut user = creation;
    let ok = unsafe {
        GetProcessTimes(
            handle,
            &mut creation,
            &mut exit,
            &mut kernel,
            &mut user,
        )
    };
    if ok == 0 {
        None
    } else {
        Some(((creation.dwHighDateTime as u64) << 32) | creation.dwLowDateTime as u64)
    }
}

fn current_process_started_ticks() -> Option<u64> {
    let handle = unsafe { GetCurrentProcess() };
    process_creation_ticks(handle)
}

struct ParentHandle(HANDLE);

impl Drop for ParentHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

enum ParentState {
    Alive(ParentHandle),
    Gone,
}

/// PID와 시작 시각(FILETIME ticks)으로 부모 프로세스 신원을 확인한다.
/// PID가 이미 종료되어 없으면 `Gone`, 다른 프로세스가 재사용 중이면 오류.
fn verify_parent_process(pid: u32, expected_ticks: u64) -> Result<ParentState, String> {
    let raw = unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            0,
            pid,
        )
    };
    if raw.is_null() {
        let code = unsafe { GetLastError() };
        if code == ERROR_INVALID_PARAMETER {
            // 해당 PID의 프로세스가 이미 종료됨
            return Ok(ParentState::Gone);
        }
        return Err(format!(
            "업데이트 대상 프로세스의 상태를 확인할 수 없습니다 (Win32 오류 {code})."
        ));
    }
    let handle = ParentHandle(raw);
    let ticks = process_creation_ticks(handle.0).ok_or_else(|| {
        format!(
            "업데이트 대상 프로세스의 시작 시각을 확인할 수 없습니다 (Win32 오류 {}).",
            unsafe { GetLastError() }
        )
    })?;
    if ticks != expected_ticks {
        return Err(
            "업데이트 대상 프로세스가 변경되었습니다(PID 재사용이 의심됨).".to_string(),
        );
    }
    Ok(ParentState::Alive(handle))
}

fn read_text_lossy(path: &Path) -> String {
    fs::read(path)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .unwrap_or_default()
}

fn exit_code_text(status: &ExitStatus) -> String {
    match status.code() {
        Some(code) => code.to_string(),
        None => "알 수 없음".to_string(),
    }
}

/// 헬퍼가 스스로 종료할 시간을 잠깐 주고, 그래도 살아 있으면 종료시킨다.
fn stop_child_briefly(child: &mut Child) {
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) => {
                if start.elapsed() >= Duration::from_millis(1000) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return;
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
        }
    }
}

fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    // canonicalize() 등이 만드는 `\\?\C:\...` / `\\?\UNC\server\share` 경로를 일반 경로로 되돌린다.
    if let Some(text) = path.to_str() {
        if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            let bytes = rest.as_bytes();
            if bytes.len() >= 3
                && bytes[0].is_ascii_alphabetic()
                && bytes[1] == b':'
                && bytes[2] == b'\\'
            {
                return PathBuf::from(rest);
            }
        }
    }
    path.to_path_buf()
}

fn absolutize(path: &Path) -> std::io::Result<PathBuf> {
    let path = strip_verbatim_prefix(path);
    if path.is_absolute() {
        Ok(path)
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

fn path_to_utf8(path: &Path) -> Result<String, UpdateError> {
    path.to_str().map(|s| s.to_string()).ok_or_else(|| {
        UpdateError::Install(format!(
            "경로에 지원하지 않는 문자가 포함되어 있습니다: {}",
            path.display()
        ))
    })
}

/// 대상 폴더에 `.comport-update-<guid>.tmp` 파일을 DeleteOnClose로 만들어 쓰기 가능 여부를 확인한다.
pub fn probe_target_folder(target_dir: &Path) -> Result<(), String> {
    let probe_name = format!(".comport-update-{}.tmp", sha256::generate_guid_hex());
    let probe_path = target_dir.join(probe_name);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .access_mode(GENERIC_WRITE | DELETE)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
        .open(&probe_path)
        .map_err(|e| format!("대상 폴더에 임시 파일을 만들지 못했습니다: {e}"))?;
    file.write_all(b"probe")
        .map_err(|e| format!("대상 폴더에 쓸 수 없습니다: {e}"))?;
    let _ = file.flush();
    // 핸들을 닫으면 FILE_FLAG_DELETE_ON_CLOSE로 자동 삭제된다.
    drop(file);
    // 혹시 남아 있으면 정리 시도(이미 삭제된 경우 오류는 무시).
    let _ = fs::remove_file(&probe_path);
    Ok(())
}

pub fn prepare_install_impl(
    release: &ReleaseInfo,
    downloaded_exe: &Path,
    target_exe: &Path,
) -> Result<(), UpdateError> {
    // 1) 입력 사전 검증 (앱 종료 전에 실패를 알 수 있도록)
    let expected_hash = sha256::normalize_sha256_hex(&release.sha256).ok_or_else(|| {
        UpdateError::Install("업데이트 정보의 SHA-256 해시가 올바르지 않습니다.".to_string())
    })?;

    let downloaded_meta = fs::metadata(downloaded_exe).map_err(|e| {
        UpdateError::Install(format!(
            "다운로드한 업데이트 파일을 찾을 수 없습니다: {} ({e})",
            downloaded_exe.display()
        ))
    })?;
    if !downloaded_meta.is_file() {
        return Err(UpdateError::Install(format!(
            "다운로드한 업데이트 경로가 파일이 아닙니다: {}",
            downloaded_exe.display()
        )));
    }

    let target_meta = fs::metadata(target_exe).map_err(|e| {
        UpdateError::Install(format!(
            "현재 실행 파일을 찾을 수 없습니다: {} ({e})",
            target_exe.display()
        ))
    })?;
    if !target_meta.is_file() {
        return Err(UpdateError::Install(format!(
            "현재 실행 파일 경로가 파일이 아닙니다: {}",
            target_exe.display()
        )));
    }

    let target_abs = absolutize(target_exe).map_err(|e| {
        UpdateError::Install(format!("현재 실행 파일의 절대 경로를 구하지 못했습니다: {e}"))
    })?;
    let source_abs = absolutize(downloaded_exe).map_err(|e| {
        UpdateError::Install(format!("업데이트 파일의 절대 경로를 구하지 못했습니다: {e}"))
    })?;

    let target_dir = target_abs
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .ok_or_else(|| {
            UpdateError::Install(format!(
                "현재 실행 파일의 폴더를 확인할 수 없습니다: {}",
                target_abs.display()
            ))
        })?;
    let update_dir = source_abs
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .ok_or_else(|| {
            UpdateError::Install(format!(
                "업데이트 폴더를 확인할 수 없습니다: {}",
                source_abs.display()
            ))
        })?;

    // 2) 대상 폴더 쓰기 가능 여부를 먼저 확인
    probe_target_folder(&target_dir).map_err(UpdateError::Install)?;

    // 3) 이전 실패 흔적 삭제
    for name in MARKER_FILES {
        let marker = update_dir.join(name);
        match fs::remove_file(&marker) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(UpdateError::Install(format!(
                    "이전 업데이트 표시 파일({name})을 정리하지 못했습니다: {e}"
                )));
            }
        }
    }

    // 4) 작업 파일 작성
    let started_ticks = current_process_started_ticks().ok_or_else(|| {
        UpdateError::Install(format!(
            "현재 프로세스의 시작 시각을 확인하지 못했습니다 (Win32 오류 {}).",
            unsafe { GetLastError() }
        ))
    })?;
    let job = InstallJob {
        target: path_to_utf8(&target_abs)?,
        source: path_to_utf8(&source_abs)?,
        sha256: expected_hash,
        parent_pid: unsafe { GetCurrentProcessId() },
        parent_started_ticks: started_ticks,
    };
    let job_path = update_dir.join("job.json");
    fs::write(&job_path, job.to_json().as_bytes()).map_err(|e| {
        UpdateError::Install(format!("업데이트 작업 파일을 작성하지 못했습니다: {e}"))
    })?;

    // 5) 다운로드/검증된 새 exe 자신을 헬퍼로 실행 (stdout/stderr/stdin null, CREATE_NO_WINDOW)
    let mut command = Command::new(&source_abs);
    command.arg("--apply-update").arg(&job_path);
    command.current_dir(&target_dir);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command.creation_flags(CREATE_NO_WINDOW);
    let mut child = command.spawn().map_err(|e| {
        UpdateError::Install(format!("업데이트 설치 도우미를 실행하지 못했습니다: {e}"))
    })?;

    // 6) 헬퍼가 준비될 때까지 ready 파일을 50ms 간격으로 최대 30초 대기
    let ready_path = update_dir.join("ready");
    let error_path = update_dir.join("helper-error");
    let deadline = Instant::now() + HELPER_WAIT_TIMEOUT;
    loop {
        if error_path.exists() {
            stop_child_briefly(&mut child);
            let detail = read_text_lossy(&error_path);
            let detail = detail.trim();
            let message = if detail.is_empty() {
                "업데이트 설치 도우미가 준비에 실패했습니다. 기존 버전은 유지됩니다.".to_string()
            } else {
                format!(
                    "업데이트 설치 도우미가 준비에 실패했습니다. 기존 버전은 유지됩니다.\n{detail}"
                )
            };
            return Err(UpdateError::Install(message));
        }
        if ready_path.exists() {
            return Ok(());
        }

        match child.try_wait() {
            Ok(Some(status)) => {
                // 종료 직전에 기록한 ready/helper-error를 다시 확인한다.
                if error_path.exists() {
                    let detail = read_text_lossy(&error_path);
                    let detail = detail.trim();
                    let code = exit_code_text(&status);
                    let message = if detail.is_empty() {
                        format!(
                            "업데이트 설치 도우미가 준비에 실패했습니다 (종료 코드 {code}). 기존 버전은 유지됩니다."
                        )
                    } else {
                        format!(
                            "업데이트 설치 도우미가 준비에 실패했습니다 (종료 코드 {code}). 기존 버전은 유지됩니다.\n{detail}"
                        )
                    };
                    return Err(UpdateError::Install(message));
                }
                if ready_path.exists() {
                    return Ok(());
                }
                let code = exit_code_text(&status);
                return Err(UpdateError::Install(format!(
                    "업데이트 설치 도우미가 준비되기 전에 종료되었습니다 (종료 코드 {code}). 기존 버전은 유지됩니다."
                )));
            }
            Ok(None) => {}
            Err(e) => {
                stop_child_briefly(&mut child);
                return Err(UpdateError::Install(format!(
                    "업데이트 설치 도우미의 상태를 확인하지 못했습니다: {e}"
                )));
            }
        }

        if Instant::now() >= deadline {
            stop_child_briefly(&mut child);
            let detail = read_text_lossy(&error_path);
            let detail = detail.trim();
            let base = "업데이트 설치 도우미가 30초 안에 준비되지 않았습니다. 기존 버전은 유지됩니다.";
            let message = if detail.is_empty() {
                base.to_string()
            } else {
                format!("{base}\n{detail}")
            };
            return Err(UpdateError::Install(message));
        }
        thread::sleep(READY_POLL_INTERVAL);
    }
}

// ---------------------------------------------------------------------------
// 설치 헬퍼 본체
// ---------------------------------------------------------------------------

/// `--apply-update <job_path>`로 실행된 헬퍼 진입점. 성공 0, 실패 1.
pub fn run_install_helper_impl(job_path: &OsStr) -> i32 {
    let path = PathBuf::from(job_path);
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| helper_main(&path)));
    match outcome {
        Ok(Ok(())) => 0,
        Ok(Err(message)) => {
            write_helper_error_if_possible(&path, &message);
            1
        }
        Err(_) => {
            write_helper_error_if_possible(
                &path,
                "업데이트 설치 도우미에서 예기치 않은 내부 오류가 발생했습니다.",
            );
            1
        }
    }
}

fn write_helper_error_if_possible(job_path: &Path, message: &str) {
    if let Some(dir) = job_path.parent() {
        if !dir.as_os_str().is_empty() && dir.is_dir() {
            let _ = fs::write(dir.join("helper-error"), message.as_bytes());
        }
    }
}

fn update_root() -> Result<PathBuf, String> {
    let local_app_data = std::env::var_os("LOCALAPPDATA")
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "LOCALAPPDATA 경로를 확인할 수 없습니다.".to_string())?;
    Ok(PathBuf::from(local_app_data)
        .join("ComportMonitorWidget")
        .join("updates"))
}

fn is_lower_hex32(text: &str) -> bool {
    text.len() == 32
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// 작업 파일이 `%LOCALAPPDATA%\ComportMonitorWidget\updates\<32hex>\job.json` 구조인지 확인한다.
/// 통과 시 정규화된 (업데이트 폴더, 대상 exe, 업데이트 원본 exe)를 반환한다.
fn validate_helper_job_paths(
    root: &Path,
    job_path: &Path,
    job: &InstallJob,
) -> Result<(PathBuf, PathBuf, PathBuf), String> {
    let canonical_root = fs::canonicalize(root)
        .map_err(|e| format!("업데이트 폴더를 확인할 수 없습니다: {e}"))?;
    let absolute_job = absolutize(job_path)
        .map_err(|e| format!("작업 파일 경로를 확인할 수 없습니다: {e}"))?;
    let canonical_job = fs::canonicalize(&absolute_job)
        .map_err(|e| format!("작업 파일을 확인할 수 없습니다: {e}"))?;
    if canonical_job.file_name().and_then(|n| n.to_str()) != Some("job.json") {
        return Err("작업 파일 이름이 올바르지 않습니다.".to_string());
    }
    let update_dir = canonical_job
        .parent()
        .ok_or_else(|| "업데이트 작업 폴더를 확인할 수 없습니다.".to_string())?
        .to_path_buf();
    if update_dir.parent() != Some(canonical_root.as_path()) {
        return Err("작업 파일이 업데이트 폴더 밖에 있습니다.".to_string());
    }
    let dir_name = update_dir.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if !is_lower_hex32(dir_name) {
        return Err("업데이트 작업 폴더 이름이 올바르지 않습니다.".to_string());
    }

    let expected_source = fs::canonicalize(update_dir.join(ASSET_NAME))
        .map_err(|e| format!("업데이트 원본 파일을 확인할 수 없습니다: {e}"))?;
    let canonical_source = fs::canonicalize(&job.source)
        .map_err(|e| format!("업데이트 원본 파일을 확인할 수 없습니다: {e}"))?;
    if canonical_source != expected_source {
        return Err("업데이트 원본 파일이 작업 폴더의 실행 파일과 일치하지 않습니다.".to_string());
    }

    let canonical_target = fs::canonicalize(&job.target)
        .map_err(|e| format!("업데이트 대상 파일을 확인할 수 없습니다: {e}"))?;
    let target_name = canonical_target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    if !target_name.eq_ignore_ascii_case(ASSET_NAME) {
        return Err("업데이트 대상 파일 이름이 올바르지 않습니다.".to_string());
    }
    if canonical_target == canonical_source
        || canonical_target.starts_with(&update_dir)
        || canonical_target.starts_with(&canonical_root)
    {
        return Err("업데이트 대상 파일이 업데이트 폴더 안에 있습니다.".to_string());
    }
    match fs::metadata(&canonical_target) {
        Ok(meta) if meta.is_file() => {}
        _ => return Err("업데이트 대상 파일이 존재하지 않습니다.".to_string()),
    }

    Ok((
        strip_verbatim_prefix(&update_dir),
        strip_verbatim_prefix(&canonical_target),
        strip_verbatim_prefix(&canonical_source),
    ))
}

fn helper_main(job_path: &Path) -> Result<(), String> {
    let job_text = fs::read_to_string(job_path)
        .map_err(|e| format!("업데이트 작업 파일을 읽지 못했습니다: {e}"))?;
    let job = InstallJob::from_json(&job_text)?;
    let raw_source = PathBuf::from(&job.source);

    // 1) source SHA-256 재검증 (ready 이전)
    let source_hash = sha256::sha256_file_hex(&raw_source)
        .map_err(|e| format!("업데이트 파일을 검증하지 못했습니다: {e}"))?;
    if !sha256::hash_matches(&source_hash, &job.sha256) {
        return Err(
            "설치 직전 파일 검증에 실패했습니다. 업데이트 파일이 변경되었거나 손상되었습니다."
                .to_string(),
        );
    }

    // 2) 부모 프로세스 신원 확인 (PID 재사용 방지)
    let parent = verify_parent_process(job.parent_pid, job.parent_started_ticks)?;

    // 3) 작업 파일/원본/대상 경로가 신뢰할 수 있는 업데이트 폴더 구조인지 확인
    let root = update_root()?;
    let (update_dir, target, source) = validate_helper_job_paths(&root, job_path, &job)?;

    // 4) 사전 검증 통과 → ready 기록
    fs::write(update_dir.join("ready"), b"ready")
        .map_err(|e| format!("준비 상태 파일을 기록하지 못했습니다: {e}"))?;

    // 5) 부모 종료 대기 (최대 30초). 시간 초과 시 교체하지 않고 실패.
    if let ParentState::Alive(handle) = parent {
        let wait = unsafe { WaitForSingleObject(handle.0, PARENT_WAIT_TIMEOUT_MS) };
        if wait != WAIT_OBJECT_0 {
            // 타임아웃 직후 부모가 이미 종료되었는지 한 번 더 확인한다.
            let already_gone = unsafe { WaitForSingleObject(handle.0, 0) } == WAIT_OBJECT_0;
            if !already_gone {
                return Err(match wait {
                    WAIT_TIMEOUT => {
                        "앱이 30초 안에 종료되지 않아 업데이트를 취소했습니다.".to_string()
                    }
                    other => format!(
                        "앱 종료를 기다리는 중 오류가 발생했습니다 (대기 결과 {other}, Win32 오류 {}).",
                        unsafe { GetLastError() }
                    ),
                });
            }
        }
    }

    // 6) 복사 → 해시 재검증 → 원자적 교체 → 새 버전 기동
    install_and_restart(job_path, &update_dir, &job, &target, &source)
}

fn append_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

struct RemoveFileOnDrop {
    path: PathBuf,
}

impl Drop for RemoveFileOnDrop {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn move_file_replace(from: &Path, to: &Path) -> Result<(), String> {
    let from_w = to_wide(from);
    let to_w = to_wide(to);
    let ok = unsafe { MoveFileExW(from_w.as_ptr(), to_w.as_ptr(), MOVEFILE_REPLACE_EXISTING) };
    if ok != 0 {
        Ok(())
    } else {
        Err(format!(
            "파일을 이동하지 못했습니다 (Win32 오류 {}).",
            unsafe { GetLastError() }
        ))
    }
}

/// ReplaceFileW로 원자적 교체를 시도하고, 실패하면 MoveFileExW(MOVEFILE_REPLACE_EXISTING)로 폴백한다.
fn replace_file(incoming: &Path, target: &Path, backup: &Path) -> Result<(), String> {
    let target_w = to_wide(target);
    let incoming_w = to_wide(incoming);
    let backup_w = to_wide(backup);

    let ok = unsafe {
        ReplaceFileW(
            target_w.as_ptr(),
            incoming_w.as_ptr(),
            backup_w.as_ptr(),
            0,
            std::ptr::null(),
            std::ptr::null(),
        )
    };
    if ok != 0 {
        return Ok(());
    }
    let replace_error = unsafe { GetLastError() };

    // 폴백 교체에서도 롤백할 수 있도록 기존 target을 backup으로 복사해 둔다(실패해도 교체는 계속).
    let backup_ok = unsafe { CopyFileW(target_w.as_ptr(), backup_w.as_ptr(), 1) } != 0;
    if !backup_ok {
        // 실패했을 수 있는 부분 백업 파일은 롤백 후보로 쓰지 않도록 제거한다.
        let _ = fs::remove_file(backup);
    }

    let ok = unsafe {
        MoveFileExW(
            incoming_w.as_ptr(),
            target_w.as_ptr(),
            MOVEFILE_REPLACE_EXISTING,
        )
    };
    if ok != 0 {
        return Ok(());
    }
    let move_error = unsafe { GetLastError() };
    // 백업 복사본이 남았다면 정리 시도
    let _ = fs::remove_file(backup);
    Err(format!(
        "업데이트 파일을 대상 파일에 교체하지 못했습니다 (ReplaceFileW 오류 {replace_error}, MoveFileExW 오류 {move_error})."
    ))
}

fn launch_detached(exe: &Path, working_dir: &Path) -> Result<(), String> {
    let mut command = Command::new(exe);
    command.current_dir(working_dir);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command.creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW);
    let child = command
        .spawn()
        .map_err(|e| format!("실행 파일({})을 시작하지 못했습니다: {e}", exe.display()))?;
    // 핸들만 닫고 프로세스는 분리해 계속 실행되게 둔다.
    drop(child);
    Ok(())
}

fn copy_verify_replace(
    source: &Path,
    target: &Path,
    incoming: &Path,
    backup: &Path,
    expected_sha256: &str,
) -> Result<(), String> {
    fs::copy(source, incoming)
        .map_err(|e| format!("업데이트 파일을 대상 폴더에 복사하지 못했습니다: {e}"))?;
    let copied_hash = sha256::sha256_file_hex(incoming)
        .map_err(|e| format!("복사한 업데이트 파일을 검증하지 못했습니다: {e}"))?;
    if !sha256::hash_matches(&copied_hash, expected_sha256) {
        return Err("복사한 업데이트 파일의 검증에 실패했습니다.".to_string());
    }
    replace_file(incoming, target, backup)
}

fn install_and_restart(
    job_path: &Path,
    update_dir: &Path,
    job: &InstallJob,
    target: &Path,
    source: &Path,
) -> Result<(), String> {
    let target_dir = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .ok_or_else(|| "대상 파일의 폴더를 확인할 수 없습니다.".to_string())?;

    let suffix_id = sha256::generate_guid_hex();
    let incoming = append_suffix(target, &format!(".incoming-{suffix_id}"));
    let backup = append_suffix(target, &format!(".backup-{suffix_id}"));
    // incoming은 성공/실패와 무관하게 남아 있으면 정리한다.
    let _incoming_guard = RemoveFileOnDrop {
        path: incoming.clone(),
    };

    let mut replaced = false;
    let attempt = match copy_verify_replace(source, target, &incoming, &backup, &job.sha256) {
        Ok(()) => {
            replaced = true;
            launch_detached(target, &target_dir)
                .map_err(|e| format!("새 버전을 시작하지 못했습니다: {e}"))
        }
        Err(e) => Err(e),
    };

    match attempt {
        Ok(()) => {
            // 성공: installed 기록, backup 삭제, job 파일 정리 (실패해도 설치는 완료된 것으로 본다)
            let _ = fs::write(update_dir.join("installed"), b"installed");
            let _ = fs::remove_file(&backup);
            let _ = fs::remove_file(job_path);
            Ok(())
        }
        Err(primary_error) => {
            let mut failure = primary_error;

            // backup이 있으면 기존 target으로 롤백 시도
            if backup.exists() {
                if replaced {
                    if let Err(e) = move_file_replace(&backup, target) {
                        failure.push_str(&format!("\n기존 버전 복구에 실패했습니다: {e}"));
                    }
                }
            } else if replaced {
                failure.push_str("\n백업 파일이 없어 기존 버전으로 되돌리지 못했습니다.");
            }

            // 기존 target(롤백 실패 시 backup 우선)을 재기동 시도
            let mut candidates: Vec<PathBuf> = Vec::new();
            if backup.exists() {
                candidates.push(backup.clone());
            }
            candidates.push(target.to_path_buf());

            let mut restart_ok = false;
            let mut restart_errors: Vec<String> = Vec::new();
            for candidate in &candidates {
                if !candidate.is_file() {
                    continue;
                }
                let working_dir = candidate
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(target_dir.as_path());
                match launch_detached(candidate, working_dir) {
                    Ok(()) => {
                        restart_ok = true;
                        break;
                    }
                    Err(e) => restart_errors.push(e),
                }
            }

            if restart_ok {
                let _ = fs::write(update_dir.join("recovered"), b"recovered");
            } else {
                for error in restart_errors {
                    failure.push_str(&format!("\n기존 버전 재시작에 실패했습니다: {error}"));
                }
                failure.push_str("\n재시작할 수 있는 실행 파일을 찾지 못했습니다.");
            }

            Err(failure)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update::{ReleaseInfo, Version};
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let unique = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "cmw-install-{label}-{}-{unique}",
            sha256::generate_guid_hex()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_job() -> InstallJob {
        InstallJob {
            target: r"C:\Users\테스트 사용자\AppData\Local\ComportMonitorWidget\ComportMonitorWidget.exe"
                .to_string(),
            source: r"C:\Users\테스트 사용자\AppData\Local\ComportMonitorWidget\updates\abc\ComportMonitorWidget.exe"
                .to_string(),
            sha256: "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD"
                .to_string(),
            parent_pid: 4321,
            parent_started_ticks: 133_000_000_000_000_000,
        }
    }

    #[test]
    fn job_json_roundtrip() {
        let job = sample_job();
        let json = job.to_json();
        let parsed = InstallJob::from_json(&json).unwrap();
        assert_eq!(
            parsed,
            InstallJob {
                sha256: job.sha256.to_lowercase(),
                ..job.clone()
            }
        );
        // 한글/공백/역슬래시가 JSON 이스케이프를 거쳐 보존된다.
        assert!(parsed.target.contains("테스트 사용자"));
        assert!(parsed.source.contains("\\updates\\abc\\"));
        // 숫자 필드는 정수 그대로 직렬화된다.
        assert!(json.contains("\"parent_pid\":4321"));
        assert!(json.contains("\"parent_started_ticks\":133000000000000000"));
    }

    #[test]
    fn job_json_rejects_invalid_inputs() {
        assert!(InstallJob::from_json("not json").is_err());
        assert!(InstallJob::from_json("[]").is_err());

        let base = sample_job();
        let mut value = json::parse(&base.to_json()).unwrap();

        // 필드 누락
        let JsonValue::Object(entries) = &mut value else {
            panic!("object expected");
        };
        entries.retain(|(k, _)| k != "sha256");
        assert!(InstallJob::from_json(&value.to_json_string()).is_err());

        // 잘못된 해시
        let mut job = sample_job();
        job.sha256 = "zz".repeat(32);
        assert!(InstallJob::from_json(&job.to_json()).is_err());

        // 0 PID
        let mut job = sample_job();
        job.parent_pid = 0;
        assert!(InstallJob::from_json(&job.to_json()).is_err());

        // 0 시작 시각
        let mut job = sample_job();
        job.parent_started_ticks = 0;
        assert!(InstallJob::from_json(&job.to_json()).is_err());

        // 타입 불일치
        let bad = r#"{"target":"a","source":"b","sha256":"BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD","parent_pid":"123","parent_started_ticks":1}"#;
        assert!(InstallJob::from_json(bad).is_err());

        // 빈 경로
        let mut job = sample_job();
        job.target = String::new();
        assert!(InstallJob::from_json(&job.to_json()).is_err());
    }

    #[test]
    fn probe_creates_and_removes_temporary_file() {
        let dir = temp_dir("probe");
        probe_target_folder(&dir).unwrap();
        // DeleteOnClose로 임시 파일이 남지 않아야 한다.
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .collect();
        assert!(leftovers.is_empty());
        let _ = fs::remove_dir_all(&dir);

        // 존재하지 않는 폴더에서는 실패해야 한다.
        let missing = dir.join("does-not-exist");
        assert!(probe_target_folder(&missing).is_err());
    }

    #[test]
    fn prepare_install_rejects_missing_inputs_before_spawn() {
        let dir = temp_dir("prepare-missing");
        let release = ReleaseInfo {
            tag: "v2.0.0".to_string(),
            version: Version {
                major: 2,
                minor: 0,
                patch: 0,
            },
            name: "test".to_string(),
            body: String::new(),
            asset_name: "ComportMonitorWidget.exe".to_string(),
            asset_url: "https://github.com/murse2000/ComportMonitorWidget/releases/download/v2.0.0/ComportMonitorWidget.exe".to_string(),
            asset_size: 1234,
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".to_string(),
        };

        let target = dir.join("target.exe");
        let downloaded = dir.join("downloaded.exe");
        fs::write(&target, b"old").unwrap();
        fs::write(&downloaded, b"new").unwrap();

        // target 없음
        let missing_target = dir.join("missing-target.exe");
        let err = prepare_install_impl(&release, &downloaded, &missing_target).unwrap_err();
        assert!(matches!(err, UpdateError::Install(_)));

        // downloaded 없음
        let missing_downloaded = dir.join("missing-downloaded.exe");
        let err = prepare_install_impl(&release, &missing_downloaded, &target).unwrap_err();
        assert!(matches!(err, UpdateError::Install(_)));

        // target이 폴더(파일 아님)
        let target_dir = dir.join("target-dir");
        fs::create_dir_all(&target_dir).unwrap();
        let err = prepare_install_impl(&release, &downloaded, &target_dir).unwrap_err();
        assert!(matches!(err, UpdateError::Install(_)));

        // release 해시 형식 오류
        let mut bad_release = release.clone();
        bad_release.sha256 = "not-a-sha".to_string();
        let err = prepare_install_impl(&bad_release, &downloaded, &target).unwrap_err();
        assert!(matches!(err, UpdateError::Install(_)));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prepare_install_writes_job_and_reports_spawn_failure() {
        let dir = temp_dir("prepare-spawn");
        let updates = dir.join("updates");
        fs::create_dir_all(&updates).unwrap();
        let target = dir.join("ComportMonitorWidget.exe");
        let downloaded = updates.join("ComportMonitorWidget.exe");
        fs::write(&target, b"old-binary").unwrap();
        // 실행 파일이 아닌 일반 파일: spawn이 실패해야 한다.
        fs::write(&downloaded, b"not-a-real-executable").unwrap();

        let release = ReleaseInfo {
            tag: "v2.0.0".to_string(),
            version: Version {
                major: 2,
                minor: 0,
                patch: 0,
            },
            name: String::new(),
            body: String::new(),
            asset_name: "ComportMonitorWidget.exe".to_string(),
            asset_url: "https://github.com/murse2000/ComportMonitorWidget/releases/download/v2.0.0/ComportMonitorWidget.exe".to_string(),
            asset_size: 8,
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".to_string(),
        };

        // 이전 실패 흔적은 실행 전에 삭제되어야 한다.
        for name in MARKER_FILES {
            fs::write(updates.join(name), b"stale").unwrap();
        }

        let err = prepare_install_impl(&release, &downloaded, &target).unwrap_err();
        assert!(matches!(err, UpdateError::Install(_)));
        // stale 표시 파일은 제거됨
        for name in MARKER_FILES {
            assert!(!updates.join(name).exists(), "{name} should be removed");
        }
        // job.json은 작성되어 있으며 내용이 유효하다.
        let job_path = updates.join("job.json");
        let job = InstallJob::from_json(&fs::read_to_string(&job_path).unwrap()).unwrap();
        assert_eq!(job.sha256, release.sha256);
        assert_eq!(job.parent_pid, std::process::id());
        assert!(job.parent_started_ticks > 0);
        assert_eq!(
            PathBuf::from(&job.target),
            absolutize(&target).unwrap()
        );
        assert_eq!(
            PathBuf::from(&job.source),
            absolutize(&downloaded).unwrap()
        );
        // 대상 폴더에 임시 파일이 남지 않았다.
        assert!(fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .all(|e| !e.file_name().to_string_lossy().starts_with(".comport-update-")));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn helper_fails_safely_for_invalid_job() {
        let dir = temp_dir("helper-bad-job");
        let job_path = dir.join("job.json");
        fs::write(&job_path, b"{ not valid json").unwrap();
        let code = run_install_helper_impl(job_path.as_os_str());
        assert_eq!(code, 1);
        assert!(!dir.join("ready").exists());
        let error = fs::read_to_string(dir.join("helper-error")).unwrap();
        assert!(error.contains("작업 파일"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn helper_rejects_hash_mismatch_before_ready() {
        let dir = temp_dir("helper-hash");
        let source = dir.join("source.exe");
        let target = dir.join("target.exe");
        fs::write(&source, b"new-binary").unwrap();
        fs::write(&target, b"old-binary").unwrap();

        let job = InstallJob {
            target: absolutize(&target).unwrap().to_string_lossy().into_owned(),
            source: absolutize(&source).unwrap().to_string_lossy().into_owned(),
            // 실제 파일 내용과 다른 해시
            sha256: "0000000000000000000000000000000000000000000000000000000000000000".to_string(),
            parent_pid: std::process::id(),
            parent_started_ticks: current_process_started_ticks().unwrap_or(0).max(1),
        };
        let job_path = dir.join("job.json");
        fs::write(&job_path, job.to_json()).unwrap();

        let code = run_install_helper_impl(job_path.as_os_str());
        assert_eq!(code, 1);
        assert!(!dir.join("ready").exists());
        let error = fs::read_to_string(dir.join("helper-error")).unwrap();
        assert!(error.contains("검증"));
        // 기존 파일은 그대로 유지된다.
        assert_eq!(fs::read(&target).unwrap(), b"old-binary");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn helper_rejects_missing_job_file() {
        let dir = temp_dir("helper-missing-job");
        let job_path = dir.join("job.json");
        let code = run_install_helper_impl(job_path.as_os_str());
        assert_eq!(code, 1);
        assert!(dir.join("helper-error").exists());
        assert!(!dir.join("ready").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn helper_rejects_reused_pid_with_different_start_ticks() {
        let dir = temp_dir("helper-pid");
        let source = dir.join("source.exe");
        let target = dir.join("target.exe");
        fs::write(&source, b"new-binary").unwrap();
        fs::write(&target, b"old-binary").unwrap();
        let source_hash = sha256::sha256_file_hex(&source).unwrap();

        // 현재 살아 있는 자기 프로세스를 부모로 지정하되 시작 시각을 다르게 위조 → PID 재사용 감지
        let job = InstallJob {
            target: absolutize(&target).unwrap().to_string_lossy().into_owned(),
            source: absolutize(&source).unwrap().to_string_lossy().into_owned(),
            sha256: source_hash,
            parent_pid: std::process::id(),
            parent_started_ticks: 12345,
        };
        let job_path = dir.join("job.json");
        fs::write(&job_path, job.to_json()).unwrap();

        let code = run_install_helper_impl(job_path.as_os_str());
        assert_eq!(code, 1);
        assert!(!dir.join("ready").exists());
        let error = fs::read_to_string(dir.join("helper-error")).unwrap();
        assert!(error.contains("변경"));
        assert_eq!(fs::read(&target).unwrap(), b"old-binary");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn helper_accepts_already_exited_parent_as_gone() {
        // 존재하지 않는 PID(0이 아닌 아주 큰 값)로 검증하면 Gone으로 간주되어야 한다.
        // (일부 Windows에서 PID 공간은 32비트지만 실재하지 않는 값 사용)
        match verify_parent_process(u32::MAX - 7, 123) {
            Ok(ParentState::Gone) => {}
            // 드물게 Access Denied 등이면 오류로 처리해도 안전하지만, 정상 환경에서는 Gone이어야 한다.
            Ok(ParentState::Alive(_)) => panic!("unexpected alive parent"),
            Err(_) => {}
        }
    }

    #[test]
    fn strip_verbatim_prefix_handles_drive_and_unc() {
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\C:\Users\test\app.exe")),
            PathBuf::from(r"C:\Users\test\app.exe")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\UNC\server\share\app.exe")),
            PathBuf::from(r"\\server\share\app.exe")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"C:\plain\app.exe")),
            PathBuf::from(r"C:\plain\app.exe")
        );
        // 드라이브 문자가 아닌 확장 경로는 그대로 둔다.
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\Volume{abc}\app.exe")),
            PathBuf::from(r"\\?\Volume{abc}\app.exe")
        );
    }

    #[test]
    fn helper_path_validation_enforces_update_folder_layout() {
        let base = temp_dir("path-validate");
        let root = base.join("updates");
        let job_dir = root.join("0123456789abcdef0123456789abcdef");
        fs::create_dir_all(&job_dir).unwrap();
        let target_dir = base.join("app");
        fs::create_dir_all(&target_dir).unwrap();
        let target = target_dir.join("ComportMonitorWidget.exe");
        let source = job_dir.join("ComportMonitorWidget.exe");
        fs::write(&target, b"old").unwrap();
        fs::write(&source, b"new").unwrap();
        let job = InstallJob {
            target: absolutize(&target).unwrap().to_string_lossy().into_owned(),
            source: absolutize(&source).unwrap().to_string_lossy().into_owned(),
            sha256: "0".repeat(64),
            parent_pid: 1,
            parent_started_ticks: 1,
        };
        let job_path = job_dir.join("job.json");
        fs::write(&job_path, job.to_json()).unwrap();

        let (dir, t, s) = validate_helper_job_paths(&root, &job_path, &job).unwrap();
        assert_eq!(dir, strip_verbatim_prefix(&fs::canonicalize(&job_dir).unwrap()));
        assert_eq!(t, strip_verbatim_prefix(&fs::canonicalize(&target).unwrap()));
        assert_eq!(s, strip_verbatim_prefix(&fs::canonicalize(&source).unwrap()));

        // 대상 파일 이름이 다르면 거부한다.
        let other_target = target_dir.join("other.exe");
        fs::write(&other_target, b"old").unwrap();
        let mut bad = job.clone();
        bad.target = absolutize(&other_target).unwrap().to_string_lossy().into_owned();
        assert!(validate_helper_job_paths(&root, &job_path, &bad).is_err());

        // 원본이 작업 폴더 밖을 가리키면 거부한다.
        let outside_source = base.join("ComportMonitorWidget.exe");
        fs::write(&outside_source, b"new").unwrap();
        let mut bad = job.clone();
        bad.source = absolutize(&outside_source).unwrap().to_string_lossy().into_owned();
        assert!(validate_helper_job_paths(&root, &job_path, &bad).is_err());

        // 작업 폴더 이름이 32자리 소문자 hex가 아니면 거부한다.
        let bad_dir = root.join("not-a-guid");
        fs::create_dir_all(&bad_dir).unwrap();
        let bad_job_path = bad_dir.join("job.json");
        fs::write(&bad_job_path, job.to_json()).unwrap();
        assert!(validate_helper_job_paths(&root, &bad_job_path, &job).is_err());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn append_suffix_builds_sibling_names() {
        let target = Path::new(r"C:\app\ComportMonitorWidget.exe");
        assert_eq!(
            append_suffix(target, ".incoming-abc"),
            PathBuf::from(r"C:\app\ComportMonitorWidget.exe.incoming-abc")
        );
    }
}
