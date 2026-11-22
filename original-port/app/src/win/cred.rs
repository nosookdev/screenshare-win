//! 암호를 Windows 자격 증명 관리자에 보관한다(설정 파일에는 쓰지 않는다).

use std::ptr::null_mut;

use windows_sys::Win32::Security::Credentials::{
    CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE,
    CRED_TYPE_GENERIC,
};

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

pub fn load(key: &str) -> Option<String> {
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
        CredFree(out as *const _);
        Some(password)
    }
}

pub fn delete(key: &str) {
    let target = wide(key);
    unsafe {
        CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0);
    }
}
