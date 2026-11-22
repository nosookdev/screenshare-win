//! Manually recovered original policy and credential construction, plus platform adapters.
use crate::recovered_ffi as ffi;
use crate::rfb::{Result, RfbError};
use aes::{
    cipher::{generic_array::GenericArray, BlockEncrypt, KeyInit},
    Aes128,
};
pub use ffi::RecoveredOptions;
use md5::{Digest, Md5};
use num_bigint::BigUint;
use std::ffi::CString;
impl Default for RecoveredOptions {
    fn default() -> Self {
        let mut v = std::mem::MaybeUninit::uninit();
        unsafe {
            ffi::ss_recovered_options_init(v.as_mut_ptr());
            v.assume_init()
        }
    }
}
impl RecoveredOptions {
    pub fn apply(&mut self, key: &str, value: &str) -> bool {
        let (Ok(k), Ok(v)) = (CString::new(key), CString::new(value)) else {
            return false;
        };
        unsafe { ffi::ss_recovered_option_apply(self, k.as_ptr(), v.as_ptr(), 0) == 1 }
    }
    pub fn session(control: bool, fit: bool, clipboard: bool) -> Self {
        let mut v = Self::default();
        v.apply("control", if control { "1" } else { "0" });
        v.apply("scaled", if fit { "1" } else { "0" });
        v.apply("sharePasteboard", if clipboard { "1" } else { "0" });
        v.apply("quality", "full");
        v.apply("panning", "scrollers");
        v
    }
}
/// Win32 gives top-left image coordinates. Adapt to the original Cocoa input and
/// let the original non-AVConference policy validate and return wire coordinates.
pub fn pointer_from_win32(x: i64, y: i64, width: usize, height: usize) -> Option<(u16, u16)> {
    if width == 0 || height == 0 {
        return None;
    }
    let (mut ox, mut oy) = (0u16, 0u16);
    let result = unsafe {
        ffi::ss_recovered_pointer_coordinates(
            1,
            0,
            width as i64,
            height as i64,
            x,
            height as i64 - y,
            &mut ox,
            &mut oy,
        )
    };
    (result == 1).then_some((ox, oy))
}
fn decode_query(s: &str) -> String {
    fn hex(b: u8) -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    }
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(a), Some(c)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push(a * 16 + c);
                i += 3;
                continue;
            }
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl RecoveredOptions {
    pub fn apply_url_options(&mut self, url: &str) {
        if let Some((_, query)) = url.split_once('?') {
            for pair in query.split('#').next().unwrap_or("").split('&') {
                let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
                self.apply(&decode_query(k), &decode_query(v));
            }
        }
    }
    pub fn validate_standard_transport(&self) -> Result<()> {
        if self.minimum_encryption_level != 0 {
            return Err(RfbError::Protocol(
                "요청한 Apple 세션 암호화는 현재 표준 연결에서 지원하지 않습니다".into(),
            ));
        }
        if self.hdr != 0 || self.num_virtual_displays != 0 || self.scaling_mode == 2 {
            return Err(RfbError::Protocol(
                "HDR·가상 디스플레이·다이내믹 해상도는 현재 지원하지 않습니다".into(),
            ));
        }
        if self.selected_screen != 0
            || self.panning_mode != 2
            || matches!(self.screen_quality_mode, 1 | 2 | 5)
        {
            return Err(RfbError::Protocol(
                "요청한 표시·스크롤 모드는 이 Windows 표준 연결에서 지원하지 않습니다".into(),
            ));
        }
        if self.auth_method == 1 {
            return Err(RfbError::Auth(
                "Kerberos 인증은 현재 지원하지 않습니다".into(),
            ));
        }
        Ok(())
    }
}
fn is_wine() -> bool {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
        let name: Vec<u16> = "ntdll.dll\0".encode_utf16().collect();
        let h = GetModuleHandleW(name.as_ptr());
        return !h.is_null() && GetProcAddress(h, b"wine_get_version\0".as_ptr()).is_some();
    }
    #[cfg(not(windows))]
    {
        false
    }
}
pub struct CredentialResponse {
    pub bytes: Vec<u8>,
    pub backend: &'static str,
}
fn validate_peer(generator: u16, prime: &[u8], peer: &[u8]) -> Result<()> {
    if !(64..=1024).contains(&prime.len()) || prime.len() != peer.len() {
        return Err(RfbError::Protocol(
            "서버의 ARD 키 길이가 올바르지 않습니다".into(),
        ));
    }
    let p = BigUint::from_bytes_be(prime);
    let y = BigUint::from_bytes_be(peer);
    let one = BigUint::from(1u8);
    if p <= BigUint::from(3u8) || generator < 2 || y <= one || y >= &p - &one {
        return Err(RfbError::Protocol(
            "서버의 ARD 키 교환 값이 올바르지 않습니다".into(),
        ));
    }
    Ok(())
}
fn fixed(n: &BigUint, len: usize) -> Vec<u8> {
    let b = n.to_bytes_be();
    let mut out = vec![0; len];
    out[len - b.len()..].copy_from_slice(&b);
    out
}
/// Native provider first. The same ARD scheme can use a portable math provider
/// on Wine or for CNG-unsupported sizes; this never chooses a weaker auth type.
pub fn ard_response(
    generator: u16,
    prime: &[u8],
    peer: &[u8],
    username: &str,
    password: &str,
) -> Result<CredentialResponse> {
    validate_peer(generator, prime, peer)?;
    let u = CString::new(username)
        .map_err(|_| RfbError::Auth("사용자 이름에 NUL 문자를 넣을 수 없습니다".into()))?;
    let p = CString::new(password)
        .map_err(|_| RfbError::Auth("암호에 NUL 문자를 넣을 수 없습니다".into()))?;
    let mut bytes = vec![0u8; 128 + prime.len()];
    let code = unsafe {
        ffi::ss_recovered_ard_response(
            generator,
            prime.as_ptr(),
            peer.as_ptr(),
            prime.len() as u32,
            u.as_ptr(),
            p.as_ptr(),
            bytes.as_mut_ptr(),
            bytes.len() as u32,
        )
    };
    if code == 0 {
        return Ok(CredentialResponse {
            bytes,
            backend: if cfg!(windows) {
                "recovered-cpp/cng"
            } else {
                "recovered-cpp/native"
            },
        });
    }
    if code != -2 && !(code == -3 && is_wine()) {
        return Err(RfbError::Auth(format!(
            "인증 계산을 준비하지 못했습니다 (암호 제공자 오류 {code})"
        )));
    }
    portable_ard(generator, prime, peer, &u, &p)
}
fn portable_ard(
    generator: u16,
    prime: &[u8],
    peer: &[u8],
    username: &CString,
    password: &CString,
) -> Result<CredentialResponse> {
    let n = prime.len();
    let mut random = vec![0u8; 2 * n];
    getrandom::getrandom(&mut random)
        .map_err(|_| RfbError::Auth("인증용 난수를 만들지 못했습니다".into()))?;
    let exponent = BigUint::from_bytes_be(&random);
    random.fill(0);
    let p = BigUint::from_bytes_be(prime);
    let public = fixed(&BigUint::from(generator).modpow(&exponent, &p), n);
    let mut shared = fixed(&BigUint::from_bytes_be(peer).modpow(&exponent, &p), n);
    let mut key = Md5::digest(&shared);
    shared.fill(0);
    let mut padding = [0u8; 128];
    getrandom::getrandom(&mut padding)
        .map_err(|_| RfbError::Auth("인증용 난수를 만들지 못했습니다".into()))?;
    let mut plain = [0u8; 128];
    let code = unsafe {
        ffi::ss_recovered_pack_credentials(
            username.as_ptr(),
            password.as_ptr(),
            padding.as_ptr(),
            plain.as_mut_ptr(),
        )
    };
    padding.fill(0);
    if code != 0 {
        return Err(RfbError::Auth("인증 정보를 구성하지 못했습니다".into()));
    }
    let cipher = Aes128::new(GenericArray::from_slice(&key));
    key.fill(0);
    for block in plain.chunks_exact_mut(16) {
        cipher.encrypt_block(GenericArray::from_mut_slice(block));
    }
    let mut bytes = plain.to_vec();
    plain.fill(0);
    bytes.extend_from_slice(&public);
    Ok(CredentialResponse {
        bytes,
        backend: "recovered-cpp/portable-crypto",
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn win32_mapping_keeps_wire_origin() {
        assert_eq!(pointer_from_win32(12, 34, 640, 480), Some((12, 34)));
        assert_eq!(pointer_from_win32(-1, 0, 640, 480), None);
        assert_eq!(pointer_from_win32(0, 481, 640, 480), None);
    }
    #[test]
    fn original_option_policy_is_live() {
        let p = RecoveredOptions::session(false, true, true);
        assert_eq!(
            (p.control_type, p.scaling_mode, p.should_share_pasteboard),
            (0, 1, 1)
        );
    }
}
#[cfg(test)]
mod original_vectors {
    use super::*;
    #[test]
    fn original_runtime_fixture_matches_static_linked_core() {
        let expected: std::collections::HashMap<_, _> =
            include_str!("../../verification/oracle-expected.txt")
                .lines()
                .map(|l| l.split_once('|').unwrap())
                .collect();
        let mut cases = 0;
        for line in include_str!("../../verification/oracle-input.txt").lines() {
            let p: Vec<_> = line.split('|').collect();
            let values: Vec<i64> = if p[0] == "options" {
                let mut o = RecoveredOptions::default();
                let before: Vec<i64> = p[5].split(',').map(|x| x.parse().unwrap()).collect();
                unsafe { std::slice::from_raw_parts_mut(&mut o as *mut _ as *mut i64, 16) }
                    .copy_from_slice(&before);
                let v: Vec<u8> = (0..p[4].len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&p[4][i..i + 2], 16).unwrap())
                    .collect();
                let k = CString::new(p[2]).unwrap();
                let v = CString::new(v).unwrap();
                assert_eq!(
                    unsafe {
                        ffi::ss_recovered_option_apply(
                            &mut o,
                            k.as_ptr(),
                            v.as_ptr(),
                            p[3].parse().unwrap(),
                        )
                    },
                    1
                );
                unsafe { std::slice::from_raw_parts(&o as *const _ as *const i64, 16) }.to_vec()
            } else {
                let a: Vec<i64> = p[2].split(',').map(|x| x.parse().unwrap()).collect();
                let (mut x, mut y) = (0xaaaa, 0xbbbb);
                let n = unsafe {
                    ffi::ss_recovered_pointer_coordinates(
                        a[0] as i32,
                        a[1] as i32,
                        a[2],
                        a[3],
                        a[4],
                        a[5],
                        &mut x,
                        &mut y,
                    )
                };
                vec![n as i64, x as i64, y as i64]
            };
            assert_eq!(
                values
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(","),
                expected[p[1]],
                "{}",
                p[1]
            );
            cases += 1;
        }
        assert_eq!(cases, 2192);
    }
    #[test]
    fn url_options_reach_original_policy_and_unsupported_modes_fail() {
        let mut p = RecoveredOptions::session(true, true, true);
        p.apply_url_options("vnc://host?control=0&scaled=0&sharePasteboard=0&quality=%66ull");
        assert_eq!(
            (
                p.control_type,
                p.scaling_mode,
                p.should_share_pasteboard,
                p.screen_quality_mode
            ),
            (0, 0, 0, 4)
        );
        p.apply_url_options("vnc://host?encrypt=all");
        assert!(p.validate_standard_transport().is_err());
        let mut p = RecoveredOptions::default();
        p.apply_url_options("vnc://host?control=%한");
        assert_eq!(p.control_type, 0);
    }
}
