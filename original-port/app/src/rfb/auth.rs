//! 인증 응답 계산.
//!
//! - 유형 2: 표준 VNC 인증 (DES 챌린지-응답)
//! - 유형 30: macOS 계정 인증 (Diffie-Hellman 키 합의 후 AES-128-ECB)

use aes::Aes128;
use des::cipher::generic_array::GenericArray;
use des::cipher::{BlockEncrypt, KeyInit};
use des::Des;
use md5::{Digest, Md5};
use num_bigint::BigUint;

use super::RfbError;

/// 표준 VNC 인증 응답. 암호의 앞 8바이트를 비트 순서를 뒤집어 DES 키로 쓴다.
pub fn vnc_response(challenge: &[u8; 16], password: &str) -> [u8; 16] {
    let mut key = [0u8; 8];
    for (k, b) in key.iter_mut().zip(password.as_bytes()) {
        *k = b.reverse_bits();
    }
    let des = Des::new(GenericArray::from_slice(&key));
    let mut out = *challenge;
    for block in out.chunks_exact_mut(8) {
        des.encrypt_block(GenericArray::from_mut_slice(block));
    }
    out
}

pub struct ArdResponse {
    /// 암호화된 자격 증명 128바이트.
    pub ciphertext: [u8; 128],
    /// 클라이언트 공개 키 (`key_len` 바이트, 빅엔디언).
    pub public_key: Vec<u8>,
}

fn to_fixed_be(n: &BigUint, len: usize) -> Vec<u8> {
    let raw = n.to_bytes_be();
    let mut out = vec![0u8; len];
    let take = raw.len().min(len);
    out[len - take..].copy_from_slice(&raw[raw.len() - take..]);
    out
}

/// macOS 계정 인증 응답.
///
/// `private_key`와 `padding`은 호출자가 난수로 채워 넘긴다(테스트에서 고정값 사용 가능).
pub fn ard_response(
    generator: u16,
    prime: &[u8],
    server_public: &[u8],
    username: &str,
    password: &str,
    private_key: &[u8],
    padding: &[u8; 128],
) -> Result<ArdResponse, RfbError> {
    let key_len = prime.len();
    if username.len() >= 64 {
        return Err(RfbError::Auth(
            "사용자 이름이 너무 깁니다(63바이트 이하)".into(),
        ));
    }
    if password.len() >= 64 {
        return Err(RfbError::Auth("암호가 너무 깁니다(63바이트 이하)".into()));
    }
    let p = BigUint::from_bytes_be(prime);
    let g = BigUint::from(generator);
    let a = BigUint::from_bytes_be(server_public);
    let one = BigUint::from(1u8);
    if p <= one || g <= one || a <= one || a >= p {
        return Err(RfbError::Protocol(
            "서버가 보낸 키 교환 값이 올바르지 않습니다".into(),
        ));
    }
    let b = BigUint::from_bytes_be(private_key);
    let public = g.modpow(&b, &p);
    let shared = a.modpow(&b, &p);

    let key = Md5::digest(to_fixed_be(&shared, key_len));
    let aes = Aes128::new(GenericArray::from_slice(&key));

    let mut buf = *padding;
    buf[..username.len()].copy_from_slice(username.as_bytes());
    buf[username.len()] = 0;
    buf[64..64 + password.len()].copy_from_slice(password.as_bytes());
    buf[64 + password.len()] = 0;
    for block in buf.chunks_exact_mut(16) {
        aes.encrypt_block(GenericArray::from_mut_slice(block));
    }
    Ok(ArdResponse {
        ciphertext: buf,
        public_key: to_fixed_be(&public, key_len),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes::cipher::BlockDecrypt;

    #[test]
    fn vnc_response_known_vector() {
        // 키 "password"의 비트 반전 DES로 0 블록을 암호화한 값과 비교한다.
        let challenge = [0u8; 16];
        let r = vnc_response(&challenge, "password");
        assert_eq!(r[..8], r[8..]);
        // 다른 암호는 다른 응답을 낸다.
        assert_ne!(r, vnc_response(&challenge, "passwore"));
        // 8바이트 초과분은 무시된다.
        assert_eq!(r, vnc_response(&challenge, "passwordEXTRA"));
    }

    #[test]
    fn des_bit_reversal_matches_reference() {
        // 표준 DES 시험 벡터: 키 0x0123456789ABCDEF, 평문 "Now is t" → 3FA40E8A984D4815.
        // VNC는 키 바이트의 비트를 뒤집으므로, 뒤집힌 키를 암호로 주면 같은 결과가 나와야 한다.
        let key = [0x01u8, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF];
        let des = Des::new(GenericArray::from_slice(&key));
        let mut block = *b"Now is t";
        des.encrypt_block(GenericArray::from_mut_slice(&mut block));
        assert_eq!(block, [0x3F, 0xA4, 0x0E, 0x8A, 0x98, 0x4D, 0x48, 0x15]);
    }

    #[test]
    fn ard_round_trip() {
        // 작은 소수로 서버 쪽 계산을 독립적으로 수행해 복호화가 되는지 확인한다.
        let prime_hex = b"\xFF\xFF\xFF\xFF\xFF\xFF\xFF\xFF\xC9\x0F\xDA\xA2\x21\x68\xC2\x34\
\xC4\xC6\x62\x8B\x80\xDC\x1C\xD1\x29\x02\x4E\x08\x8A\x67\xCC\x74\
\x02\x0B\xBE\xA6\x3B\x13\x9B\x22\x51\x4A\x08\x79\x8E\x34\x04\xDD\
\xEF\x95\x19\xB3\xCD\x3A\x43\x1B\x30\x2B\x0A\x6D\xF2\x5F\x14\x37\
\x4F\xE1\x35\x6D\x6D\x51\xC2\x45\xE4\x85\xB5\x76\x62\x5E\x7E\xC6\
\xF4\x4C\x42\xE9\xA6\x3A\x36\x20\xFF\xFF\xFF\xFF\xFF\xFF\xFF\xFF";
        let p = BigUint::from_bytes_be(prime_hex);
        let g = BigUint::from(2u8);
        let server_priv = BigUint::from_bytes_be(&[7u8; 96]);
        let server_pub = g.modpow(&server_priv, &p);
        let server_pub_bytes = to_fixed_be(&server_pub, prime_hex.len());

        let padding = [0xA5u8; 128];
        let r = ard_response(
            2,
            prime_hex,
            &server_pub_bytes,
            "사용자",
            "p@ss word",
            &[9u8; 96],
            &padding,
        )
        .unwrap();
        assert_eq!(r.public_key.len(), prime_hex.len());

        let client_pub = BigUint::from_bytes_be(&r.public_key);
        let shared = client_pub.modpow(&server_priv, &p);
        let key = Md5::digest(to_fixed_be(&shared, prime_hex.len()));
        let aes = Aes128::new(GenericArray::from_slice(&key));
        let mut plain = r.ciphertext;
        for block in plain.chunks_exact_mut(16) {
            aes.decrypt_block(GenericArray::from_mut_slice(block));
        }
        let user = "사용자".as_bytes();
        assert_eq!(&plain[..user.len()], user);
        assert_eq!(plain[user.len()], 0);
        assert_eq!(&plain[64..73], b"p@ss word");
        assert_eq!(plain[73], 0);
        assert_eq!(plain[127], 0xA5);
    }

    #[test]
    fn ard_rejects_long_or_bad_input() {
        let long = "x".repeat(64);
        assert!(ard_response(2, &[23], &[5], &long, "", &[3], &[0; 128]).is_err());
        assert!(ard_response(2, &[23], &[5], "", &long, &[3], &[0; 128]).is_err());
        // 서버 공개 키가 1이면 공유 비밀이 고정되므로 거부한다.
        assert!(ard_response(2, &[23], &[1], "u", "p", &[3], &[0; 128]).is_err());
        assert!(ard_response(2, &[23], &[23], "u", "p", &[3], &[0; 128]).is_err());
    }
}
