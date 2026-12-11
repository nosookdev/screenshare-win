//! 암호를 Windows 자격 증명 관리자에 보관한다(설정 파일에는 쓰지 않는다).

use std::ptr::null_mut;

use windows_sys::Win32::Security::Credentials::{
    CredDeleteW, CredEnumerateW, CredFree, CredReadW, CredWriteW, CREDENTIALW,
    CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
};

use screenshare_core::config::{parse_credential_key, CREDENTIAL_PREFIX};

use super::wide;

pub fn save(key: &str, username: &str, password: &str) -> bool {
    let mut target = wide(key);
    let mut user = wide(username);
    let secret: Vec<u8> = password
        .encode_utf16()
        .flat_map(|c| c.to_le_bytes())
        .collect();
    let mut cred: CREDENTIALW = unsafe { std::mem::zeroed() };
    cred.Type = CRED_TYPE_GENERIC;
    cred.TargetName = target.as_mut_ptr();
    cred.UserName = user.as_mut_ptr();
    cred.CredentialBlobSize = secret.len() as u32;
    cred.CredentialBlob = secret.as_ptr() as *mut u8;
    cred.Persist = CRED_PERSIST_LOCAL_MACHINE;
    unsafe { CredWriteW(&cred, 0) != 0 }
}

/// 널로 끝나는 UTF-16 문자열 포인터를 문자열로.
unsafe fn from_wide_ptr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0;
    while *p.add(len) != 0 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
}

/// 저장된 (사용자 이름, 암호).
pub fn load_full(key: &str) -> Option<(String, String)> {
    let target = wide(key);
    let mut out: *mut CREDENTIALW = null_mut();
    unsafe {
        if CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut out) == 0 || out.is_null() {
            return None;
        }
        let c = &*out;
        let bytes: &[u8] = if c.CredentialBlob.is_null() {
            &[]
        } else {
            std::slice::from_raw_parts(c.CredentialBlob as *const u8, c.CredentialBlobSize as usize)
        };
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect();
        let password = String::from_utf16_lossy(&units);
        let username = from_wide_ptr(c.UserName);
        CredFree(out as *const _);
        Some((username, password))
    }
}

pub fn load(key: &str) -> Option<String> {
    load_full(key).map(|(_, password)| password)
}

/// 이 프로그램이 저장한 자격 증명 하나(암호는 고를 때 따로 읽는다).
pub struct Saved {
    pub key: String,
    pub host: String,
    pub port: u16,
    pub username: String,
}

/// 이 프로그램이 저장한 자격 증명 목록. 다른 프로그램의 것은 포함하지 않는다.
pub fn list() -> Vec<Saved> {
    let filter = wide(&format!("{CREDENTIAL_PREFIX}*"));
    let mut count = 0u32;
    let mut items: *mut *mut CREDENTIALW = null_mut();
    let mut out = Vec::new();
    unsafe {
        if CredEnumerateW(filter.as_ptr(), 0, &mut count, &mut items) == 0 || items.is_null() {
            return out;
        }
        for i in 0..count as usize {
            let c = *items.add(i);
            if c.is_null() || (*c).Type != CRED_TYPE_GENERIC {
                continue;
            }
            let key = from_wide_ptr((*c).TargetName);
            if let Some((host, port)) = parse_credential_key(&key) {
                out.push(Saved {
                    key,
                    host,
                    port,
                    username: from_wide_ptr((*c).UserName),
                });
            }
        }
        CredFree(items as *const _);
    }
    out.sort_by(|a, b| (&a.host, a.port).cmp(&(&b.host, b.port)));
    out
}

pub fn delete(key: &str) {
    let target = wide(key);
    unsafe {
        CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0);
    }
}
