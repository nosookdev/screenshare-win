//! 개발·시험용 모의 VNC 서버.
//!
//!   cargo run --example mock_server -- [포트=5999] [너비=1280] [높이=800]
//!
//! 인증 없이 접속을 받아 움직이는 시험 화면을 보내고, 클라이언트가 보낸
//! 키·마우스·클립보드 입력을 표준 출력에 기록한다. F12 키를 받으면 화면
//! 크기를 바꿔 해상도 변경 처리도 시험할 수 있다. 실제 Mac 없이 클라이언트의
//! 화면 표시와 입력 전송을 확인할 때 쓴다.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use screenshare_core::rfb::PixelFormat;

fn rd(s: &mut TcpStream, n: usize) -> std::io::Result<Vec<u8>> {
    let mut b = vec![0u8; n];
    s.read_exact(&mut b)?;
    Ok(b)
}

fn enc_pixel(pf: &PixelFormat, c: u32, out: &mut Vec<u8>) {
    let q = |v: u32, max: u16| v * max as u32 / 255;
    let v = q((c >> 16) & 255, pf.red_max) << pf.red_shift
        | q((c >> 8) & 255, pf.green_max) << pf.green_shift
        | q(c & 255, pf.blue_max) << pf.blue_shift;
    match pf.bits_per_pixel {
        8 => out.push(v as u8),
        16 => out.extend_from_slice(&(v as u16).to_le_bytes()),
        _ => out.extend_from_slice(&v.to_le_bytes()),
    }
}

/// 시험 화면: 색 막대, 격자, 모서리 표시, 움직이는 상자.
fn pixel(x: usize, y: usize, w: usize, h: usize, t: usize) -> u32 {
    let bx = 40 + (t * 12) % (w.saturating_sub(200).max(1));
    let by = h / 2 - 40;
    if x >= bx && x < bx + 120 && y >= by && y < by + 80 {
        return 0x00FF_D400;
    }
    // 모서리 표시(크기·잘림 확인용)
    let corner = 24;
    let near = |a: usize, b: usize| a < corner || a >= b - corner;
    if near(x, w) && near(y, h) {
        return 0x00FF_0000;
    }
    if x == 0 || y == 0 || x == w - 1 || y == h - 1 {
        return 0x00FF_FFFF;
    }
    if y < h / 4 {
        const BARS: [u32; 8] = [
            0xFFFFFF, 0xFFFF00, 0x00FFFF, 0x00FF00, 0xFF00FF, 0xFF0000, 0x0000FF, 0x000000,
        ];
        return BARS[x * 8 / w];
    }
    if y < h / 2 {
        let v = (x * 255 / w) as u32;
        return v << 16 | v << 8 | v;
    }
    if x % 64 == 0 || y % 64 == 0 {
        return 0x0060_6060;
    }
    // 1픽셀 줄무늬(축소 품질 확인용)
    if y > h * 3 / 4 && x < w / 3 {
        return if x % 2 == 0 { 0x00FF_FFFF } else { 0 };
    }
    0x0018_2838
}

/// 갱신 메시지 머리(사각형 개수 포함).
fn header(rects: u16) -> Vec<u8> {
    let mut m = vec![0u8, 0];
    m.extend_from_slice(&rects.to_be_bytes());
    m
}

fn rect_head(m: &mut Vec<u8>, x: usize, y: usize, w: usize, h: usize, enc: i32) {
    for v in [x, y, w, h] {
        m.extend_from_slice(&(v as u16).to_be_bytes());
    }
    m.extend_from_slice(&enc.to_be_bytes());
}

#[allow(clippy::too_many_arguments)]
fn raw_rect(
    m: &mut Vec<u8>,
    pf: &PixelFormat,
    x: usize,
    y: usize,
    rw: usize,
    rh: usize,
    w: usize,
    h: usize,
    t: usize,
) {
    rect_head(m, x, y, rw, rh, 0);
    for yy in y..y + rh {
        for xx in x..x + rw {
            enc_pixel(pf, pixel(xx, yy, w, h, t), m);
        }
    }
}

/// 24x24 십자 모양 커서(핫스팟은 가운데).
fn cursor_rect(m: &mut Vec<u8>, pf: &PixelFormat) {
    let n = 24usize;
    rect_head(m, n / 2, n / 2, n, n, -239);
    let on = |x: usize, y: usize| (x as i32 - 12).abs() <= 1 || (y as i32 - 12).abs() <= 1;
    for y in 0..n {
        for x in 0..n {
            let edge = (x as i32 - 12).abs() == 1 || (y as i32 - 12).abs() == 1;
            enc_pixel(pf, if edge { 0x00FF_FFFF } else { 0x00FF_0080 }, m);
        }
    }
    for y in 0..n {
        let mut row = [0u8; 3];
        for x in 0..n {
            if on(x, y) {
                row[x / 8] |= 0x80 >> (x % 8);
            }
        }
        m.extend_from_slice(&row);
    }
}

/// 서버 상태: 현재 화면 크기와 클라이언트 요청.
struct State {
    size: (usize, usize),
    pf: PixelFormat,
    pending: bool,
    full: bool,
    resize: bool,
    cursor: bool,
}

fn fixture_auth(s: &mut TcpStream, auth: &str) -> std::io::Result<bool> {
    use aes::{
        cipher::{generic_array::GenericArray, BlockDecrypt, KeyInit},
        Aes128,
    };
    use md5::{Digest, Md5};
    use num_bigint::BigUint;
    let kind = if auth == "ard" { 30u8 } else { 1 };
    s.write_all(&[1, kind])?;
    let choice = rd(s, 1)?[0];
    if choice != kind {
        return Ok(false);
    }
    let ok = if kind == 30 {
        let hex="FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD129024E088A67CC74020BBEA63B139B22514A08798E3404DDEF9519B3CD3A431B302B0A6DF25F14374FE1356D6D51C245E485B576625E7EC6F44C42E9A637ED6B0BFF5CB6F406B7EDEE386BFB5A899FA5AE9F24117C4B1FE649286651ECE65381FFFFFFFFFFFFFFFF";
        let prime: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        let n = prime.len();
        let p = BigUint::from_bytes_be(&prime);
        let secret = BigUint::from(12345u32);
        let fixed = |v: BigUint| {
            let b = v.to_bytes_be();
            let mut o = vec![0u8; n];
            o[n - b.len()..].copy_from_slice(&b);
            o
        };
        let public = fixed(BigUint::from(2u8).modpow(&secret, &p));
        s.write_all(&2u16.to_be_bytes())?;
        s.write_all(&(n as u16).to_be_bytes())?;
        s.write_all(&prime)?;
        s.write_all(&public)?;
        let mut encrypted = rd(s, 128)?;
        let client = BigUint::from_bytes_be(&rd(s, n)?);
        let shared = fixed(client.modpow(&secret, &p));
        let cipher = Aes128::new(GenericArray::from_slice(&Md5::digest(shared)));
        for b in encrypted.chunks_exact_mut(16) {
            cipher.decrypt_block(GenericArray::from_mut_slice(b));
        }
        let field = |b: &[u8]| {
            b.iter()
                .copied()
                .take_while(|x| *x != 0)
                .collect::<Vec<_>>()
        };
        field(&encrypted[..64]) == b"tester" && field(&encrypted[64..]) == b"correct horse"
    } else {
        true
    };
    if ok {
        s.write_all(&0u32.to_be_bytes())?;
        println!("AUTH_OK kind={kind}");
    } else {
        let reason = b"Fixture authentication failed";
        s.write_all(&1u32.to_be_bytes())?;
        s.write_all(&(reason.len() as u32).to_be_bytes())?;
        s.write_all(reason)?;
        println!("AUTH_REJECT kind={kind}");
    }
    Ok(ok)
}

fn serve(mut s: TcpStream, w: usize, h: usize, auth: String) -> std::io::Result<()> {
    s.set_nodelay(true)?;
    s.write_all(b"RFB 003.889\n")?;
    let v = rd(&mut s, 12)?;
    println!("클라이언트 버전: {}", String::from_utf8_lossy(&v).trim());
    if !fixture_auth(&mut s, &auth)? {
        return Ok(());
    }
    rd(&mut s, 1)?;
    let name = "모의 Mac".as_bytes();
    s.write_all(&(w as u16).to_be_bytes())?;
    s.write_all(&(h as u16).to_be_bytes())?;
    s.write_all(&PixelFormat::FULL.to_bytes())?;
    s.write_all(&(name.len() as u32).to_be_bytes())?;
    s.write_all(name)?;

    let state = Arc::new(Mutex::new(State {
        size: (w, h),
        pf: PixelFormat::FULL,
        pending: false,
        full: false,
        resize: false,
        cursor: false,
    }));
    let mut out = s.try_clone()?;
    let shared = state.clone();
    thread::spawn(move || {
        let start = Instant::now();
        let mut last_t = usize::MAX;
        loop {
            thread::sleep(Duration::from_millis(30));
            let mut st = shared.lock().unwrap();
            if !st.pending {
                continue;
            }
            let t = (start.elapsed().as_millis() / 100) as usize;
            if !st.full && !st.resize && !st.cursor && t == last_t {
                continue;
            }
            let (w, h) = st.size;
            let pf = st.pf;
            let mut rects = 0u16;
            let mut body = Vec::new();
            if st.resize {
                rect_head(&mut body, 0, 0, w, h, -223);
                rects += 1;
            }
            if st.cursor {
                cursor_rect(&mut body, &pf);
                rects += 1;
            }
            if st.full || st.resize {
                raw_rect(&mut body, &pf, 0, 0, w, h, w, h, t);
            } else {
                // 움직이는 상자가 지나가는 띠만 다시 보낸다.
                raw_rect(&mut body, &pf, 0, h / 2 - 40, w, 80, w, h, t);
            }
            rects += 1;
            st.pending = false;
            st.full = false;
            st.resize = false;
            st.cursor = false;
            drop(st);
            let mut msg = header(rects);
            msg.extend_from_slice(&body);
            if out.write_all(&msg).is_err() {
                return;
            }
            last_t = t;
        }
    });

    loop {
        let ty = rd(&mut s, 1)?[0];
        match ty {
            0 => {
                let m = rd(&mut s, 19)?;
                let new = PixelFormat::parse(m[3..].try_into().unwrap());
                println!("픽셀 형식: {}비트", new.bits_per_pixel);
                state.lock().unwrap().pf = new;
            }
            2 => {
                let m = rd(&mut s, 3)?;
                let n = u16::from_be_bytes([m[1], m[2]]) as usize;
                let list: Vec<i32> = rd(&mut s, n * 4)?
                    .chunks_exact(4)
                    .map(|c| i32::from_be_bytes(c.try_into().unwrap()))
                    .collect();
                println!("인코딩 목록: {list:?}");
                state.lock().unwrap().cursor = list.contains(&-239);
            }
            3 => {
                let m = rd(&mut s, 9)?;
                let mut st = state.lock().unwrap();
                st.pending = true;
                st.full |= m[0] == 0;
            }
            4 => {
                let m = rd(&mut s, 7)?;
                let sym = u32::from_be_bytes(m[3..7].try_into().unwrap());
                println!("키 {} 0x{sym:04x}", if m[0] != 0 { "누름" } else { "뗌  " });
                // F12를 누르면 화면 크기를 바꾼다(해상도 변경 시험용).
                if sym == 0xffc9 && m[0] != 0 {
                    let mut st = state.lock().unwrap();
                    st.size = if st.size == (w, h) {
                        (w * 3 / 4, h * 3 / 4)
                    } else {
                        (w, h)
                    };
                    st.resize = true;
                    println!("화면 크기 변경: {}x{}", st.size.0, st.size.1);
                }
            }
            5 => {
                let m = rd(&mut s, 5)?;
                let (x, y) = (
                    u16::from_be_bytes([m[1], m[2]]),
                    u16::from_be_bytes([m[3], m[4]]),
                );
                println!("포인터 버튼={:07b} ({x}, {y})", m[0]);
            }
            6 => {
                let m = rd(&mut s, 7)?;
                let len = u32::from_be_bytes(m[3..7].try_into().unwrap()) as usize;
                let text = rd(&mut s, len)?;
                println!("클립보드: {:?}", String::from_utf8_lossy(&text));
            }
            other => {
                println!("알 수 없는 메시지 {other}");
                return Ok(());
            }
        }
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let port: u16 = args.next().and_then(|a| a.parse().ok()).unwrap_or(5999);
    let w: usize = args.next().and_then(|a| a.parse().ok()).unwrap_or(1280);
    let h: usize = args.next().and_then(|a| a.parse().ok()).unwrap_or(800);
    let auth = args.next().unwrap_or_else(|| "none".into());
    let listener = TcpListener::bind(("127.0.0.1", port)).expect("포트를 열 수 없습니다");
    println!("모의 서버 대기 중: 127.0.0.1:{port} ({w}x{h})");
    for conn in listener.incoming().flatten() {
        println!("── 접속: {:?}", conn.peer_addr().ok());
        let auth = auth.clone();
        thread::spawn(move || {
            let r = serve(conn, w, h, auth);
            println!("── 종료: {r:?}");
        });
    }
}
