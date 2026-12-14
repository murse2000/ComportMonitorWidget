//! CNG(BCrypt) 기반 SHA-256 스트리밍 해시와 난수 GUID 생성.

use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Security::Cryptography::{
    BCryptCloseAlgorithmProvider, BCryptCreateHash, BCryptDestroyHash, BCryptFinishHash,
    BCryptGenRandom, BCryptGetProperty, BCryptHashData, BCryptOpenAlgorithmProvider,
    BCRYPT_ALG_HANDLE, BCRYPT_HASH_HANDLE, BCRYPT_HASH_LENGTH, BCRYPT_OBJECT_LENGTH,
    BCRYPT_SHA256_ALGORITHM, BCRYPT_USE_SYSTEM_PREFERRED_RNG,
};

const SHA256_LEN: usize = 32;

struct AlgHandle(BCRYPT_ALG_HANDLE);

impl Drop for AlgHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                BCryptCloseAlgorithmProvider(self.0, 0);
            }
        }
    }
}

struct HashHandle(BCRYPT_HASH_HANDLE);

impl Drop for HashHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                BCryptDestroyHash(self.0);
            }
        }
    }
}

fn status_text(status: i32) -> String {
    format!("NTSTATUS 0x{:08X}", status as u32)
}

fn query_u32_property(
    alg: BCRYPT_ALG_HANDLE,
    property: windows_sys::core::PCWSTR,
) -> Result<u32, String> {
    let mut value: u32 = 0;
    let mut result_len: u32 = 0;
    let status = unsafe {
        BCryptGetProperty(
            alg,
            property,
            &mut value as *mut u32 as *mut u8,
            std::mem::size_of::<u32>() as u32,
            &mut result_len,
            0,
        )
    };
    if status < 0 {
        return Err(format!("BCryptGetProperty 실패 ({})", status_text(status)));
    }
    Ok(value)
}

/// BCrypt SHA-256 증분 해시.
pub struct Sha256 {
    // 필드 선언 순서 = 드롭 순서: 해시 핸들 → 해시 객체 버퍼 → 알고리즘 핸들.
    hash: HashHandle,
    _object: Vec<u8>,
    _alg: AlgHandle,
}

impl Sha256 {
    pub fn new() -> Result<Self, String> {
        let mut raw_alg: BCRYPT_ALG_HANDLE = ptr::null_mut();
        let status = unsafe {
            BCryptOpenAlgorithmProvider(
                &mut raw_alg,
                BCRYPT_SHA256_ALGORITHM,
                ptr::null(),
                0,
            )
        };
        if status < 0 || raw_alg.is_null() {
            return Err(format!(
                "SHA-256 알고리즘을 초기화하지 못했습니다 ({})",
                status_text(status)
            ));
        }
        let alg = AlgHandle(raw_alg);

        let object_len = query_u32_property(alg.0, BCRYPT_OBJECT_LENGTH)?;
        let hash_len = query_u32_property(alg.0, BCRYPT_HASH_LENGTH)?;
        if hash_len as usize != SHA256_LEN {
            return Err(format!(
                "SHA-256 해시 길이가 예상과 다릅니다 ({hash_len}바이트)"
            ));
        }

        let mut object = vec![0u8; object_len as usize];
        let mut raw_hash: BCRYPT_HASH_HANDLE = ptr::null_mut();
        let status = unsafe {
            BCryptCreateHash(
                alg.0,
                &mut raw_hash,
                object.as_mut_ptr(),
                object_len,
                ptr::null(),
                0,
                0,
            )
        };
        if status < 0 || raw_hash.is_null() {
            return Err(format!(
                "SHA-256 해시 객체를 만들지 못했습니다 ({})",
                status_text(status)
            ));
        }

        Ok(Self {
            hash: HashHandle(raw_hash),
            _object: object,
            _alg: alg,
        })
    }

    pub fn update(&mut self, data: &[u8]) -> Result<(), String> {
        // BCryptHashData 의 길이 인자는 u32 이므로 큰 입력은 나눠서 전달한다.
        for chunk in data.chunks(1 << 30) {
            if chunk.is_empty() {
                continue;
            }
            let status =
                unsafe { BCryptHashData(self.hash.0, chunk.as_ptr(), chunk.len() as u32, 0) };
            if status < 0 {
                return Err(format!(
                    "SHA-256 해시를 갱신하지 못했습니다 ({})",
                    status_text(status)
                ));
            }
        }
        Ok(())
    }

    pub fn finish(self) -> Result<[u8; SHA256_LEN], String> {
        let mut digest = [0u8; SHA256_LEN];
        let status = unsafe {
            BCryptFinishHash(
                self.hash.0,
                digest.as_mut_ptr(),
                SHA256_LEN as u32,
                0,
            )
        };
        if status < 0 {
            return Err(format!(
                "SHA-256 해시를 마무리하지 못했습니다 ({})",
                status_text(status)
            ));
        }
        Ok(digest)
    }
}

pub fn sha256_bytes(data: &[u8]) -> Result<[u8; SHA256_LEN], String> {
    let mut hasher = Sha256::new()?;
    hasher.update(data)?;
    hasher.finish()
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// 파일 전체의 SHA-256을 소문자 16진수 문자열로 계산한다.
pub fn sha256_file_hex(path: &Path) -> Result<String, String> {
    let mut file =
        File::open(path).map_err(|e| format!("파일({})을 열 수 없습니다: {e}", path.display()))?;
    let mut hasher = Sha256::new()?;
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|e| format!("파일({})을 읽을 수 없습니다: {e}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read])?;
    }
    let digest = hasher.finish()?;
    Ok(hex_encode(&digest))
}

/// 64자리 16진수 문자열인지 확인한다(대소문자 허용).
pub fn is_valid_sha256_hex(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// 64자리 16진수 문자열을 소문자로 정규화한다. 형식이 틀리면 None.
pub fn normalize_sha256_hex(text: &str) -> Option<String> {
    if !is_valid_sha256_hex(text) {
        return None;
    }
    Some(text.to_ascii_lowercase())
}

/// 두 SHA-256 16진수 문자열을 대소문자 구분 없이 비교한다.
pub fn hash_matches(actual_hex: &str, expected_hex: &str) -> bool {
    is_valid_sha256_hex(expected_hex)
        && actual_hex.len() == expected_hex.len()
        && actual_hex.eq_ignore_ascii_case(expected_hex)
}

/// 32자리 소문자 16진수 GUID(난수 16바이트)를 만든다.
pub fn generate_guid_hex() -> String {
    let mut bytes = [0u8; 16];
    let status = unsafe {
        BCryptGenRandom(
            ptr::null_mut(),
            bytes.as_mut_ptr(),
            bytes.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status >= 0 {
        return hex_encode(&bytes);
    }

    // CNG 난수를 얻지 못한 경우의 최후 폴백: 시간/프로세스/카운터를 섞어 해시한다.
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id() as u64;
    let mut seed = Vec::with_capacity(40);
    seed.extend_from_slice(&nanos.to_le_bytes());
    seed.extend_from_slice(&pid.to_le_bytes());
    seed.extend_from_slice(&counter.to_le_bytes());
    seed.extend_from_slice(&status.to_le_bytes());
    match sha256_bytes(&seed) {
        Ok(digest) => hex_encode(&digest[..16]),
        Err(_) => {
            // 해시조차 실패하는 극단적인 경우에도 32자리 hex 형식은 유지한다.
            let mixed = nanos ^ ((pid as u128) << 64) ^ (counter as u128);
            let low = mixed as u64;
            let high = (mixed >> 64) as u64;
            hex_encode(&low.to_le_bytes())
                + &hex_encode(&high.to_le_bytes())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn sha256_known_vectors() {
        // "abc"
        assert_eq!(
            hex_encode(&sha256_bytes(b"abc").unwrap()),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        // 빈 입력
        assert_eq!(
            hex_encode(&sha256_bytes(b"").unwrap()),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        // 448비트 경계를 넘는 두 블록 입력
        assert_eq!(
            hex_encode(
                &sha256_bytes(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq").unwrap()
            ),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn streaming_matches_one_shot() {
        let data: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
        let one_shot = hex_encode(&sha256_bytes(&data).unwrap());

        let mut hasher = Sha256::new().unwrap();
        for chunk in data.chunks(37) {
            hasher.update(chunk).unwrap();
        }
        let streamed = hex_encode(&hasher.finish().unwrap());
        assert_eq!(one_shot, streamed);
        assert_eq!(streamed.len(), 64);
    }

    #[test]
    fn hash_format_and_case_insensitive_compare() {
        let digest = "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD";
        assert!(is_valid_sha256_hex(digest));
        assert_eq!(
            normalize_sha256_hex(digest).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(hash_matches(
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            digest
        ));
        assert!(!hash_matches("00", digest));
        assert!(!hash_matches(digest, "not-a-hash"));
        assert!(!is_valid_sha256_hex("abc"));
        assert!(normalize_sha256_hex(&"g".repeat(64)).is_none());
    }

    #[test]
    fn file_hash_matches_bytes() {
        let dir = std::env::temp_dir().join(format!("cmw-sha-test-{}", generate_guid_hex()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sample.bin");
        fs::write(&path, b"abc").unwrap();
        let actual = sha256_file_hex(&path).unwrap();
        assert_eq!(
            actual,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let _ = fs::remove_dir_all(&dir);

        // 존재하지 않는 파일은 오류
        let missing = std::env::temp_dir().join(format!("cmw-missing-{}", generate_guid_hex()));
        assert!(sha256_file_hex(&missing).is_err());
    }

    #[test]
    fn guid_is_32_lowercase_hex_and_unique() {
        let a = generate_guid_hex();
        let b = generate_guid_hex();
        assert_eq!(a.len(), 32);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        assert_ne!(a, b);
    }
}
