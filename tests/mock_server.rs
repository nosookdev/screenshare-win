//! 모의 RFB 서버로 인증·인코딩·입력 전송을 끝에서 끝까지 확인한다.
//!
//! 서버 쪽 인코더와 인증 검증은 이 파일에서 따로 구현해, 클라이언트 코드와
//! 같은 실수를 공유하지 않도록 했다.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::thread;
use std::time::Duration;

use aes::cipher::generic_array::GenericArray;
use aes::cipher::{BlockDecrypt, BlockEncrypt, KeyInit};
use flate2::{Compress, Compression, FlushCompress};
use md5::{Digest, Md5};
use num_bigint::BigUint;

use screenshare_core::rfb::{
    self, ConnectOptions, CursorShape, EncodingPreset, PixelFormat, Quality, RfbError, ServerEvent,
};

const USER: &str = "tester";
const PASS: &str = "correct horse";
const VNC_PASS: &str = "vncpass1";

// ───────────────────────── 서버 쪽 도우미 ─────────────────────────

fn rd(s: &mut TcpStream, n: usize) -> Vec<u8> {
    let mut b = vec![0u8; n];
    s.read_exact(&mut b).unwrap();
    b
}

fn be16(v: usize) -> [u8; 2] {
    (v as u16).to_be_bytes()
}

fn enc_pixel(pf: &PixelFormat, c: u32) -> Vec<u8> {
    let q = |v: u32, max: u16| v * max as u32 / 255;
    let v = q((c >> 16) & 255, pf.red_max) << pf.red_shift
        | q((c >> 8) & 255, pf.green_max) << pf.green_shift
        | q(c & 255, pf.blue_max) << pf.blue_shift;
    match pf.bits_per_pixel {
        8 => vec![v as u8],
        16 => (v as u16).to_le_bytes().to_vec(),
        _ => v.to_le_bytes().to_vec(),
    }
}

fn enc_cpixel(pf: &PixelFormat, c: u32) -> Vec<u8> {
    let mut b = enc_pixel(pf, c);
    if pf.bits_per_pixel == 32 {
        b.truncate(3);
    }
    b
}

fn deflate(z: &mut Compress, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 256);
    let mut pos = 0;
    loop {
        let before = z.total_in();
        z.compress_vec(&data[pos..], &mut out, FlushCompress::Sync).unwrap();
        pos += (z.total_in() - before) as usize;
        if pos == data.len() && out.len() < out.capacity() {
            return out;
        }
        out.reserve(4096);
    }
}

/// 결정적 의사 난수.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) as u32
    }

    /// 픽셀 형식에 상관없이 정확히 표현되는 색(채널마다 0 또는 255) 또는 임의 색.
    fn color(&mut self, exact: bool) -> u32 {
        let v = self.next();
        if exact {
            let ch = |bit: u32| if v >> bit & 1 == 1 { 255 } else { 0 };
            ch(0) << 16 | ch(1) << 8 | ch(2)
        } else {
            v & 0x00FF_FFFF
        }
    }
}

/// 서버가 그리는 화면과 같은 내용을 유지하는 기준 이미지.
struct Canvas {
    w: usize,
    h: usize,
    px: Vec<u32>,
}

impl Canvas {
    fn new(w: usize, h: usize) -> Canvas {
        Canvas { w, h, px: vec![0; w * h] }
    }

    fn put(&mut self, x: usize, y: usize, w: usize, h: usize, src: &[u32]) {
        for row in 0..h {
            let d = (y + row) * self.w + x;
            self.px[d..d + w].copy_from_slice(&src[row * w..row * w + w]);
        }
    }

    fn resize(&mut self, w: usize, h: usize) {
        let mut px = vec![0u32; w * h];
        for y in 0..h.min(self.h) {
            for x in 0..w.min(self.w) {
                px[y * w + x] = self.px[y * self.w + x];
            }
        }
        *self = Canvas { w, h, px };
    }
}

struct Server {
    s: TcpStream,
    pf: PixelFormat,
    exact: bool,
    rng: Rng,
    canvas: Canvas,
    zlib: Compress,
    zrle: Compress,
}

impl Server {
    fn header(&mut self, rects: usize) {
        self.s.write_all(&[0, 0]).unwrap();
        self.s.write_all(&be16(rects)).unwrap();
    }

    fn rect(&mut self, x: usize, y: usize, w: usize, h: usize, enc: i32) {
        let mut m = Vec::new();
        for v in [x, y, w, h] {
            m.extend_from_slice(&be16(v));
        }
        m.extend_from_slice(&enc.to_be_bytes());
        self.s.write_all(&m).unwrap();
    }

    fn noise(&mut self, n: usize) -> Vec<u32> {
        let exact = self.exact;
        (0..n).map(|_| self.rng.color(exact)).collect()
    }

    fn raw_bytes(&self, px: &[u32]) -> Vec<u8> {
        px.iter().flat_map(|&c| enc_pixel(&self.pf, c)).collect()
    }

    fn send_raw(&mut self, x: usize, y: usize, w: usize, h: usize) {
        let px = self.noise(w * h);
        self.rect(x, y, w, h, 0);
        let bytes = self.raw_bytes(&px);
        self.s.write_all(&bytes).unwrap();
        self.canvas.put(x, y, w, h, &px);
    }

    fn send_copyrect(&mut self, sx: usize, sy: usize, x: usize, y: usize, w: usize, h: usize) {
        self.rect(x, y, w, h, 1);
        self.s.write_all(&be16(sx)).unwrap();
        self.s.write_all(&be16(sy)).unwrap();
        let mut tmp = vec![0u32; w * h];
        for row in 0..h {
            let s = (sy + row) * self.canvas.w + sx;
            tmp[row * w..row * w + w].copy_from_slice(&self.canvas.px[s..s + w]);
        }
        self.canvas.put(x, y, w, h, &tmp);
    }

    fn send_rre(&mut self, x: usize, y: usize, w: usize, h: usize) {
        let exact = self.exact;
        let bg = self.rng.color(exact);
        let mut px = vec![bg; w * h];
        let subs = [(0, 0, w / 2, h / 3), (w / 3, h / 2, w / 2, h / 2), (w - 1, h - 1, 1, 1)];
        let mut m = Vec::new();
        m.extend_from_slice(&(subs.len() as u32).to_be_bytes());
        m.extend_from_slice(&enc_pixel(&self.pf, bg));
        for (sx, sy, sw, sh) in subs {
            let c = self.rng.color(exact);
            m.extend_from_slice(&enc_pixel(&self.pf, c));
            for v in [sx, sy, sw, sh] {
                m.extend_from_slice(&be16(v));
            }
            for row in sy..sy + sh {
                px[row * w + sx..row * w + sx + sw].fill(c);
            }
        }
        self.rect(x, y, w, h, 2);
        self.s.write_all(&m).unwrap();
        self.canvas.put(x, y, w, h, &px);
    }

    fn send_hextile(&mut self, x: usize, y: usize, w: usize, h: usize) {
        let exact = self.exact;
        let pf = self.pf;
        let mut px = vec![0u32; w * h];
        let mut m = Vec::new();
        let (mut bg, mut fg) = (0u32, 0u32);
        let mut index = 0;
        for ty in (0..h).step_by(16) {
            let th = (h - ty).min(16);
            for tx in (0..w).step_by(16) {
                let tw = (w - tx).min(16);
                let mut tile = vec![0u32; tw * th];
                match index % 5 {
                    0 => {
                        tile = self.noise(tw * th);
                        m.push(1);
                        m.extend(tile.iter().flat_map(|&c| enc_pixel(&pf, c)));
                    }
                    1 => {
                        bg = self.rng.color(exact);
                        tile.fill(bg);
                        m.push(2);
                        m.extend_from_slice(&enc_pixel(&pf, bg));
                    }
                    2 => {
                        // 이전 배경을 그대로 쓰고 전경색 사각형 두 개.
                        fg = self.rng.color(exact);
                        tile.fill(bg);
                        m.push(4 | 8);
                        m.extend_from_slice(&enc_pixel(&pf, fg));
                        let subs = [(0usize, 0usize, tw, 1usize), (tw - 1, th - 1, 1, 1)];
                        m.push(subs.len() as u8);
                        for (sx, sy, sw, sh) in subs {
                            m.push((sx << 4 | sy) as u8);
                            m.push(((sw - 1) << 4 | (sh - 1)) as u8);
                            for row in sy..sy + sh {
                                tile[row * tw + sx..row * tw + sx + sw].fill(fg);
                            }
                        }
                    }
                    3 => {
                        // 색을 따로 지정한 사각형.
                        bg = self.rng.color(exact);
                        tile.fill(bg);
                        m.push(2 | 8 | 16);
                        m.extend_from_slice(&enc_pixel(&pf, bg));
                        let subs = [(0usize, 0usize, 1usize, th), (tw / 2, th / 2, tw - tw / 2, 1)];
                        m.push(subs.len() as u8);
                        for (sx, sy, sw, sh) in subs {
                            let c = self.rng.color(exact);
                            m.extend_from_slice(&enc_pixel(&pf, c));
                            m.push((sx << 4 | sy) as u8);
                            m.push(((sw - 1) << 4 | (sh - 1)) as u8);
                            for row in sy..sy + sh {
                                tile[row * tw + sx..row * tw + sx + sw].fill(c);
                            }
                        }
                    }
                    _ => {
                        // 아무 플래그 없음: 이전 배경으로 채움.
                        tile.fill(bg);
                        m.push(0);
                    }
                }
                let _ = fg;
                for row in 0..th {
                    px[(ty + row) * w + tx..(ty + row) * w + tx + tw]
                        .copy_from_slice(&tile[row * tw..row * tw + tw]);
                }
                index += 1;
            }
        }
        self.rect(x, y, w, h, 5);
        self.s.write_all(&m).unwrap();
        self.canvas.put(x, y, w, h, &px);
    }

    fn send_zlib(&mut self, x: usize, y: usize, w: usize, h: usize) {
        let px = self.noise(w * h);
        let raw = self.raw_bytes(&px);
        let data = deflate(&mut self.zlib, &raw);
        self.rect(x, y, w, h, 6);
        self.s.write_all(&(data.len() as u32).to_be_bytes()).unwrap();
        self.s.write_all(&data).unwrap();
        self.canvas.put(x, y, w, h, &px);
    }

    fn zrle_run(out: &mut Vec<u8>, mut len: usize) {
        len -= 1;
        while len >= 255 {
            out.push(255);
            len -= 255;
        }
        out.push(len as u8);
    }

    fn send_zrle(&mut self, x: usize, y: usize, w: usize, h: usize) {
        let exact = self.exact;
        let pf = self.pf;
        let mut px = vec![0u32; w * h];
        let mut m = Vec::new();
        let mut index = 0;
        for ty in (0..h).step_by(64) {
            let th = (h - ty).min(64);
            for tx in (0..w).step_by(64) {
                let tw = (w - tx).min(64);
                let n = tw * th;
                let mut tile = vec![0u32; n];
                match index % 8 {
                    0 => {
                        tile = self.noise(n);
                        m.push(0);
                        m.extend(tile.iter().flat_map(|&c| enc_cpixel(&pf, c)));
                    }
                    1 => {
                        let c = self.rng.color(exact);
                        tile.fill(c);
                        m.push(1);
                        m.extend_from_slice(&enc_cpixel(&pf, c));
                    }
                    k @ 2..=5 => {
                        // 묶음 팔레트: 크기 2, 3, 5, 16.
                        let size = [2usize, 3, 5, 16][k - 2];
                        let bits = match size {
                            2 => 1,
                            3..=4 => 2,
                            _ => 4,
                        };
                        let palette: Vec<u32> = (0..size).map(|_| self.rng.color(exact)).collect();
                        m.push(size as u8);
                        for &c in &palette {
                            m.extend_from_slice(&enc_cpixel(&pf, c));
                        }
                        for row in 0..th {
                            let mut bytes = vec![0u8; (tw * bits + 7) / 8];
                            for col in 0..tw {
                                let idx = self.rng.next() as usize % size;
                                tile[row * tw + col] = palette[idx];
                                let bit = col * bits;
                                bytes[bit / 8] |= (idx as u8) << (8 - bits - bit % 8);
                            }
                            m.extend_from_slice(&bytes);
                        }
                    }
                    6 => {
                        // 일반 RLE: 길이가 제각각인 런(255 경계 포함).
                        m.push(128);
                        let mut i = 0;
                        let lens = [1usize, 255, 256, 3, 700, 2];
                        let mut li = 0;
                        while i < n {
                            let run = lens[li % lens.len()].min(n - i);
                            li += 1;
                            let c = self.rng.color(exact);
                            m.extend_from_slice(&enc_cpixel(&pf, c));
                            Self::zrle_run(&mut m, run);
                            tile[i..i + run].fill(c);
                            i += run;
                        }
                    }
                    _ => {
                        // 팔레트 RLE.
                        let size = 7usize;
                        let palette: Vec<u32> = (0..size).map(|_| self.rng.color(exact)).collect();
                        m.push(128 + size as u8);
                        for &c in &palette {
                            m.extend_from_slice(&enc_cpixel(&pf, c));
                        }
                        let mut i = 0;
                        let lens = [1usize, 1, 40, 256, 2, 511];
                        let mut li = 0;
                        while i < n {
                            let run = lens[li % lens.len()].min(n - i);
                            li += 1;
                            let idx = self.rng.next() as usize % size;
                            if run == 1 {
                                m.push(idx as u8);
                            } else {
                                m.push(idx as u8 | 128);
                                Self::zrle_run(&mut m, run);
                            }
                            tile[i..i + run].fill(palette[idx]);
                            i += run;
                        }
                    }
                }
                for row in 0..th {
                    px[(ty + row) * w + tx..(ty + row) * w + tx + tw]
                        .copy_from_slice(&tile[row * tw..row * tw + tw]);
                }
                index += 1;
            }
        }
        let data = deflate(&mut self.zrle, &m);
        self.rect(x, y, w, h, 16);
        self.s.write_all(&(data.len() as u32).to_be_bytes()).unwrap();
        self.s.write_all(&data).unwrap();
        self.canvas.put(x, y, w, h, &px);
    }

    /// 커서를 보내고 클라이언트가 만들어야 할 모양을 돌려준다.
    fn send_cursor(&mut self, w: usize, h: usize, hot: (usize, usize)) -> CursorShape {
        let px = self.noise(w * h);
        let row = (w + 7) / 8;
        let mut mask = vec![0u8; row * h];
        let mut expect = vec![0u32; w * h];
        for y in 0..h {
            for x in 0..w {
                if (x + y) % 3 != 0 {
                    mask[y * row + x / 8] |= 0x80 >> (x % 8);
                    expect[y * w + x] = px[y * w + x] | 0xFF00_0000;
                }
            }
        }
        self.rect(hot.0, hot.1, w, h, -239);
        let bytes = self.raw_bytes(&px);
        self.s.write_all(&bytes).unwrap();
        self.s.write_all(&mask).unwrap();
        CursorShape { width: w, height: h, hot_x: hot.0, hot_y: hot.1, pixels: expect }
    }

    fn send_resize(&mut self, w: usize, h: usize) {
        self.rect(0, 0, w, h, -223);
        self.canvas.resize(w, h);
    }
}

fn be_fixed(n: &BigUint, len: usize) -> Vec<u8> {
    let raw = n.to_bytes_be();
    let mut out = vec![0u8; len];
    out[len - raw.len()..].copy_from_slice(&raw);
    out
}

/// 인증을 처리한다. 성공하면 true.
fn server_auth(s: &mut TcpStream, offered: &[u8]) -> bool {
    s.write_all(b"RFB 003.889\n").unwrap();
    assert_eq!(rd(s, 12), b"RFB 003.008\n");
    s.write_all(&[offered.len() as u8]).unwrap();
    s.write_all(offered).unwrap();
    let choice = rd(s, 1)[0];
    assert!(offered.contains(&choice), "제시하지 않은 유형 선택: {choice}");
    let ok = match choice {
        1 => true,
        2 => {
            let challenge: Vec<u8> = (0u8..16).map(|i| i.wrapping_mul(37).wrapping_add(5)).collect();
            s.write_all(&challenge).unwrap();
            let response = rd(s, 16);
            let mut key = [0u8; 8];
            for (k, b) in key.iter_mut().zip(VNC_PASS.bytes()) {
                *k = b.reverse_bits();
            }
            let des = des::Des::new(GenericArray::from_slice(&key));
            let mut expect = challenge.clone();
            for block in expect.chunks_exact_mut(8) {
                des.encrypt_block(GenericArray::from_mut_slice(block));
            }
            response == expect
        }
        30 => {
            // 1024비트 법(소수일 필요는 없다: 양쪽 계산이 일치하는지만 본다).
            let key_len = 128usize;
            let mut prime = vec![0xC3u8; key_len];
            prime[0] = 0xFF;
            prime[key_len - 1] = 0x4B;
            let p = BigUint::from_bytes_be(&prime);
            let g = BigUint::from(2u8);
            let secret = BigUint::from_bytes_be(&[0x5Au8; 100]);
            let public = be_fixed(&g.modpow(&secret, &p), key_len);
            s.write_all(&2u16.to_be_bytes()).unwrap();
            s.write_all(&(key_len as u16).to_be_bytes()).unwrap();
            s.write_all(&prime).unwrap();
            s.write_all(&public).unwrap();
            let mut cipher = rd(s, 128);
            let client_public = BigUint::from_bytes_be(&rd(s, key_len));
            let shared = be_fixed(&client_public.modpow(&secret, &p), key_len);
            let aes = aes::Aes128::new(GenericArray::from_slice(&Md5::digest(&shared)));
            for block in cipher.chunks_exact_mut(16) {
                aes.decrypt_block(GenericArray::from_mut_slice(block));
            }
            let field = |b: &[u8]| b[..b.iter().position(|&c| c == 0).unwrap()].to_vec();
            field(&cipher[..64]) == USER.as_bytes() && field(&cipher[64..]) == PASS.as_bytes()
        }
        other => panic!("예상하지 못한 유형: {other}"),
    };
    if ok {
        s.write_all(&0u32.to_be_bytes()).unwrap();
    } else {
        let reason = "Authentication failed";
        s.write_all(&1u32.to_be_bytes()).unwrap();
        s.write_all(&(reason.len() as u32).to_be_bytes()).unwrap();
        s.write_all(reason.as_bytes()).unwrap();
    }
    ok
}

/// 클라이언트가 보낸 메시지 (유형, 본문).
type ClientMsg = (u8, Vec<u8>);

struct Handle {
    port: u16,
    messages: Receiver<ClientMsg>,
    /// 서버가 마지막에 가진 기준 화면.
    result: Receiver<(Canvas, CursorShape, Vec<i32>)>,
}

fn start(offered: &'static [u8], w: usize, h: usize, exact: bool) -> Handle {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (msg_tx, messages): (Sender<ClientMsg>, _) = channel();
    let (res_tx, result) = channel();
    thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        if !server_auth(&mut s, offered) {
            return;
        }
        assert_eq!(rd(&mut s, 1), [1], "공유 플래그");
        // 서버 기본 형식은 일부러 클라이언트 요청과 다르게 둔다(빅엔디언).
        let native = PixelFormat { big_endian: true, ..PixelFormat::FULL };
        let name = "테스트 Mac".as_bytes();
        s.write_all(&be16(w)).unwrap();
        s.write_all(&be16(h)).unwrap();
        s.write_all(&native.to_bytes()).unwrap();
        s.write_all(&(name.len() as u32).to_be_bytes()).unwrap();
        s.write_all(name).unwrap();

        let m = rd(&mut s, 20);
        assert_eq!(m[0], 0);
        let pf = PixelFormat::parse(m[4..].try_into().unwrap());
        let m = rd(&mut s, 4);
        assert_eq!(m[0], 2);
        let count = u16::from_be_bytes([m[2], m[3]]) as usize;
        let encodings: Vec<i32> = rd(&mut s, count * 4)
            .chunks_exact(4)
            .map(|c| i32::from_be_bytes(c.try_into().unwrap()))
            .collect();
        let m = rd(&mut s, 10);
        assert_eq!(m[..2], [3, 0], "첫 요청은 전체 갱신");

        let mut sv = Server {
            s: s.try_clone().unwrap(),
            pf,
            exact,
            rng: Rng(0x1234_5678_9ABC_DEF0 ^ w as u64),
            canvas: Canvas::new(w, h),
            zlib: Compress::new(Compression::default(), true),
            zrle: Compress::new(Compression::default(), true),
        };
        let compat = !encodings.contains(&16);

        sv.header(1);
        sv.send_raw(0, 0, w, h);
        sv.header(2);
        sv.send_rre(10, 10, 50, 30);
        sv.send_hextile(5, 40, 70, 37);
        if !compat {
            sv.header(3);
            sv.send_zlib(60, 3, 33, 21);
            sv.send_zrle(0, 0, w, h);
            sv.send_zlib(1, 50, 64, 17);
            // 같은 압축 스트림을 이어 쓰는 두 번째 ZRLE.
            sv.header(2);
            sv.send_zrle(20, 20, 70, 70);
            sv.send_raw(w - 3, h - 2, 3, 2);
        }
        // 색상표·종소리·클립보드 메시지가 섞여도 흐름이 유지되는지 본다.
        s.write_all(&[1, 0, 0, 0, 0, 2]).unwrap();
        s.write_all(&[0u8; 12]).unwrap();
        let text = "clip ✓ 한글";
        s.write_all(&[3, 0, 0, 0]).unwrap();
        s.write_all(&(text.len() as u32).to_be_bytes()).unwrap();
        s.write_all(text.as_bytes()).unwrap();

        sv.header(2);
        sv.send_copyrect(0, 0, 30, 20, 80, 60);
        let cursor = sv.send_cursor(11, 9, (2, 3));
        // 화면 크기 변경 후 새 영역에 그리기. 빈 사각형도 끼워 넣는다.
        sv.header(3);
        sv.send_resize(w - 30, h + 10);
        sv.send_raw(0, h, w - 30, 10);
        sv.send_raw(5, 5, 0, 0);
        s.write_all(&[2]).unwrap();

        res_tx.send((sv.canvas, cursor, encodings)).unwrap();

        // 이후 클라이언트 메시지를 기록한다.
        loop {
            let mut ty = [0u8; 1];
            if s.read_exact(&mut ty).is_err() {
                return;
            }
            let body = match ty[0] {
                3 => rd(&mut s, 9),
                4 => rd(&mut s, 7),
                5 => rd(&mut s, 5),
                6 => {
                    let head = rd(&mut s, 7);
                    let len = u32::from_be_bytes(head[3..7].try_into().unwrap()) as usize;
                    rd(&mut s, len)
                }
                other => panic!("예상하지 못한 클라이언트 메시지: {other}"),
            };
            if msg_tx.send((ty[0], body)).is_err() {
                return;
            }
        }
    });
    Handle { port, messages, result }
}

// ───────────────────────── 시험 ─────────────────────────

const MAC_TYPES: &[u8] = &[30, 33, 36, 31, 32, 2, 35];

fn options(port: u16, user: &str, pass: &str) -> ConnectOptions {
    let mut o = ConnectOptions::new("127.0.0.1", port);
    o.username = user.into();
    o.password = pass.into();
    o
}

fn full_session(quality: Quality, preset: EncodingPreset, user: &str, pass: &str, expect_sec: u8) {
    let (w, h) = (150usize, 100usize);
    let server = start(MAC_TYPES, w, h, quality != Quality::Full);
    let mut opts = options(server.port, user, pass);
    opts.quality = quality;
    opts.encodings = preset;
    let (mut reader, writer, info) = rfb::connect(&opts).expect("연결");
    assert_eq!(info.name, "테스트 Mac");
    assert_eq!((info.width, info.height), (w, h));
    assert_eq!(info.version, (3, 889));
    assert_eq!(info.security_used, expect_sec);
    assert!(info.native_format.big_endian);

    let mut events = Vec::new();
    loop {
        reader.poll(&mut |e| events.push(e)).expect("서버 메시지");
        if events.last() == Some(&ServerEvent::Bell) {
            break;
        }
    }
    let (canvas, cursor, encodings) = server.result.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(encodings.contains(&16), preset == EncodingPreset::Auto);
    assert!(encodings.contains(&-239) && encodings.contains(&-223));

    {
        let fb = reader.framebuffer();
        let fb = fb.lock().unwrap();
        assert_eq!((fb.width, fb.height), (canvas.w, canvas.h));
        if let Some(i) = (0..fb.data.len()).find(|&i| fb.data[i] != canvas.px[i]) {
            panic!(
                "픽셀 불일치 @({}, {}): {:06x} != {:06x}",
                i % fb.width,
                i / fb.width,
                fb.data[i],
                canvas.px[i]
            );
        }
    }
    assert!(events.contains(&ServerEvent::CutText("clip ✓ 한글".into())));
    assert!(events.contains(&ServerEvent::Cursor(cursor)));
    assert!(events.contains(&ServerEvent::Resize { width: w - 30, height: h + 10 }));
    // 빈 사각형은 갱신으로 알리지 않는다.
    assert!(!events.iter().any(|e| matches!(e, ServerEvent::Update(r) if r.is_empty())));

    writer.key(true, 0xffe9).unwrap();
    writer.key(false, 0x61).unwrap();
    writer.pointer(0b101, 300, 7).unwrap();
    writer.cut_text("a\r\nbé한").unwrap();
    let mut got = Vec::new();
    while got.len() < 4 {
        let (ty, body) = server.messages.recv_timeout(Duration::from_secs(10)).unwrap();
        if ty == 3 {
            // 자동 갱신 요청. 크기 변경 직후 요청은 전체(비증분)이며 새 크기를 쓴다.
            let (rw, rh) = (
                u16::from_be_bytes([body[5], body[6]]) as usize,
                u16::from_be_bytes([body[7], body[8]]) as usize,
            );
            if body[0] == 0 {
                assert_eq!((rw, rh), (w - 30, h + 10));
            }
            continue;
        }
        got.push((ty, body));
    }
    assert_eq!(got[0], (4, vec![1, 0, 0, 0, 0, 0xff, 0xe9]));
    assert_eq!(got[1], (4, vec![0, 0, 0, 0, 0, 0, 0x61]));
    assert_eq!(got[2], (5, vec![0b101, 1, 44, 0, 7]));
    assert_eq!(got[3], (6, "a\nbé한".as_bytes().to_vec()));
    writer.shutdown();
    assert!(reader.poll(&mut |_| {}).is_err());
}

#[test]
fn mac_account_auth_full_color() {
    full_session(Quality::Full, EncodingPreset::Auto, USER, PASS, 30);
}

#[test]
fn vnc_password_auth_16bit() {
    full_session(Quality::Medium, EncodingPreset::Auto, "", VNC_PASS, 2);
}

#[test]
fn low_color_8bit() {
    full_session(Quality::Low, EncodingPreset::Auto, USER, PASS, 30);
}

#[test]
fn compatible_encodings() {
    full_session(Quality::Full, EncodingPreset::Compatible, USER, PASS, 30);
}

#[test]
fn wrong_password_is_reported() {
    let server = start(MAC_TYPES, 16, 16, false);
    match rfb::connect(&options(server.port, USER, "wrong")) {
        Err(RfbError::Auth(m)) => {
            assert!(m.contains("인증에 실패"), "{m}");
            assert!(m.contains("Authentication failed"), "{m}");
        }
        other => panic!("인증 오류를 기대함: {:?}", other.map(|_| ())),
    }
    let server = start(MAC_TYPES, 16, 16, false);
    assert!(matches!(
        rfb::connect(&options(server.port, "", "badvnc")),
        Err(RfbError::Auth(_))
    ));
}

#[test]
fn missing_credentials_do_not_touch_auth() {
    // 자격 증명이 없으면 유형을 고르기 전에 멈춘다(서버에 실패 기록을 남기지 않는다).
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let t = thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        s.write_all(b"RFB 003.889\n").unwrap();
        rd(&mut s, 12);
        s.write_all(&[MAC_TYPES.len() as u8]).unwrap();
        s.write_all(MAC_TYPES).unwrap();
        let mut b = [0u8; 1];
        // 클라이언트는 아무것도 보내지 않고 끊어야 한다.
        s.read(&mut b).unwrap_or(0)
    });
    assert!(matches!(rfb::connect(&options(port, "", "")), Err(RfbError::Auth(_))));
    assert_eq!(t.join().unwrap(), 0);
}

#[test]
fn no_auth_server_and_probe() {
    let server = start(&[1], 150, 100, false);
    let (version, types) = {
        // probe는 별도 연결이므로 따로 띄운 서버가 아니라 간이 리스너로 확인한다.
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let p = l.local_addr().unwrap().port();
        thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            s.write_all(b"RFB 003.889\n").unwrap();
            rd(&mut s, 12);
            s.write_all(&[2, 30, 2]).unwrap();
        });
        rfb::probe("127.0.0.1", p, Duration::from_secs(5)).unwrap()
    };
    assert_eq!(version, (3, 889));
    assert_eq!(types, vec![30, 2]);
    let (_, _, info) = rfb::connect(&options(server.port, "", "")).unwrap();
    assert_eq!(info.security_used, 1);
}

#[test]
fn malformed_server_data_is_rejected() {
    fn serve(payload: Vec<u8>) -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            s.write_all(b"RFB 003.008\n").unwrap();
            rd(&mut s, 12);
            s.write_all(&[1, 1]).unwrap();
            rd(&mut s, 1);
            s.write_all(&0u32.to_be_bytes()).unwrap();
            rd(&mut s, 1);
            s.write_all(&be16(32)).unwrap();
            s.write_all(&be16(32)).unwrap();
            s.write_all(&PixelFormat::FULL.to_bytes()).unwrap();
            s.write_all(&0u32.to_be_bytes()).unwrap();
            rd(&mut s, 20);
            let m = rd(&mut s, 4);
            rd(&mut s, u16::from_be_bytes([m[2], m[3]]) as usize * 4);
            rd(&mut s, 10);
            s.write_all(&payload).unwrap();
            thread::sleep(Duration::from_millis(300));
        });
        port
    }
    let rect = |x: u16, y: u16, w: u16, h: u16, enc: i32| -> Vec<u8> {
        let mut m = vec![0u8, 0, 0, 1];
        for v in [x, y, w, h] {
            m.extend_from_slice(&v.to_be_bytes());
        }
        m.extend_from_slice(&enc.to_be_bytes());
        m
    };
    let mut cases: Vec<(&str, Vec<u8>)> = Vec::new();
    cases.push(("범위 밖 사각형", rect(20, 20, 20, 20, 0)));
    cases.push(("모르는 인코딩", rect(0, 0, 4, 4, 99)));
    cases.push(("모르는 메시지", vec![77]));
    let mut m = rect(0, 0, 8, 8, 1);
    m.extend_from_slice(&[0, 30, 0, 30]);
    cases.push(("범위 밖 CopyRect 원본", m));
    let mut m = rect(0, 0, 8, 8, 16);
    m.extend_from_slice(&5u32.to_be_bytes());
    m.extend_from_slice(&[1, 2, 3, 4, 5]);
    cases.push(("깨진 ZRLE 압축", m));
    let mut m = rect(0, 0, 8, 8, 16);
    m.extend_from_slice(&0xFFFF_FFFFu32.to_be_bytes());
    cases.push(("지나치게 큰 압축 길이", m));
    let mut m = rect(0, 0, 16, 16, 5);
    m.extend_from_slice(&[2 | 8, 0, 0, 0, 0, 1, 0xF0, 0xF0]);
    cases.push(("타일을 넘는 Hextile 사각형", m));
    let mut m = rect(0, 0, 8, 8, 2);
    m.extend_from_slice(&1u32.to_be_bytes());
    m.extend_from_slice(&[0; 4]);
    m.extend_from_slice(&[0; 4]);
    m.extend_from_slice(&[0, 4, 0, 4, 0, 9, 0, 1]);
    cases.push(("사각형을 넘는 RRE", m));
    cases.push(("지나치게 큰 화면", rect(0, 0, 40000, 100, -223)));

    for (name, payload) in cases {
        let port = serve(payload);
        let (mut reader, _w, _) = rfb::connect(&options(port, "", "")).unwrap();
        let r = reader.poll(&mut |_| {});
        assert!(matches!(r, Err(RfbError::Protocol(_))), "{name}: {r:?}");
    }
}

/// 입력한 자격 증명보다 약한 인증만 내세우는 서버에는 아무것도 보내지 않고 끊는다.
#[test]
fn weaker_auth_is_refused() {
    let cases: [(&[u8], &str, &str); 4] =
        [(&[1], USER, PASS), (&[1, 2], USER, PASS), (&[2], USER, PASS), (&[1], "", VNC_PASS)];
    for (offered, user, pass) in cases {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let offered = offered.to_vec();
        let t = thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            s.write_all(b"RFB 003.889\n").unwrap();
            rd(&mut s, 12);
            s.write_all(&[offered.len() as u8]).unwrap();
            s.write_all(&offered).unwrap();
            s.read(&mut [0u8; 1]).unwrap_or(0)
        });
        assert!(matches!(rfb::connect(&options(port, user, pass)), Err(RfbError::Auth(_))));
        assert_eq!(t.join().unwrap(), 0);
    }
}

#[cfg(unix)]
#[test]
fn tunnel_relays_and_reports_failure() {
    use screenshare_core::tunnel;
    use std::process::Command;
    // cat은 받은 것을 그대로 돌려주므로 양방향 중계를 확인할 수 있다.
    let mut t = tunnel::open(Command::new("cat")).unwrap();
    let data: Vec<u8> = (0..3_000_000u32).map(|i| (i * 7 >> 3) as u8).collect();
    let mut w = t.stream.try_clone().unwrap();
    let copy = data.clone();
    let writer = thread::spawn(move || w.write_all(&copy).unwrap());
    assert_eq!(rd(&mut t.stream, data.len()), data);
    writer.join().unwrap();
    // 소켓을 끊으면 자식 프로세스도 끝난다.
    t.stream.shutdown(std::net::Shutdown::Both).unwrap();
    assert!(t.failure().is_some());

    let mut c = Command::new("sh");
    c.args(["-c", "echo 'Permission denied' >&2; exit 255"]);
    let mut t = tunnel::open(c).unwrap();
    assert_eq!(t.stream.read(&mut [0u8; 1]).unwrap_or(0), 0);
    assert!(t.failure().unwrap().contains("Permission denied"));
}
