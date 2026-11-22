//! RFB(VNC) 클라이언트: 연결·인증·서버 메시지 해석·입력 전송.

pub mod auth;
mod decode;
pub mod pixel;

use std::fmt;
use std::io::{self, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use flate2::Decompress;

pub use pixel::{Converter, Framebuffer, PixelFormat, Rect};

pub const DEFAULT_PORT: u16 = 5900;

pub const SEC_NONE: u8 = 1;
pub const SEC_VNC: u8 = 2;
pub const SEC_ARD: u8 = 30;

pub const ENC_RAW: i32 = 0;
pub const ENC_COPYRECT: i32 = 1;
pub const ENC_RRE: i32 = 2;
pub const ENC_HEXTILE: i32 = 5;
pub const ENC_ZLIB: i32 = 6;
pub const ENC_ZRLE: i32 = 16;
pub const ENC_CURSOR: i32 = -239;
pub const ENC_DESKTOP_SIZE: i32 = -223;

/// 서버가 알릴 수 있는 화면의 최대 크기(한 변).
const MAX_DIMENSION: usize = 16384;
/// 압축 데이터 한 덩어리의 최대 크기.
const MAX_COMPRESSED: usize = 64 * 1024 * 1024;
/// 서버가 보내는 텍스트(이름·클립보드)의 최대 크기.
const MAX_TEXT: usize = 8 * 1024 * 1024;

#[derive(Debug)]
pub enum RfbError {
    Io(io::Error),
    /// 서버가 규격에 맞지 않는 데이터를 보냈거나 지원하지 않는 기능을 요구함.
    Protocol(String),
    /// 인증 실패 또는 자격 증명 부족.
    Auth(String),
}

impl fmt::Display for RfbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RfbError::Io(e) => match e.kind() {
                io::ErrorKind::UnexpectedEof => write!(f, "서버가 연결을 종료했습니다"),
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => {
                    write!(f, "서버 응답 시간이 초과되었습니다")
                }
                io::ErrorKind::ConnectionRefused => write!(
                    f,
                    "연결이 거부되었습니다. Mac의 화면 공유가 켜져 있는지 확인하세요"
                ),
                _ => write!(f, "네트워크 오류: {e}"),
            },
            RfbError::Protocol(m) => write!(f, "프로토콜 오류: {m}"),
            RfbError::Auth(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for RfbError {}

impl From<io::Error> for RfbError {
    fn from(e: io::Error) -> Self {
        RfbError::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, RfbError>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    Full,
    Medium,
    Low,
}

impl Quality {
    pub fn pixel_format(self) -> PixelFormat {
        match self {
            Quality::Full => PixelFormat::FULL,
            Quality::Medium => PixelFormat::MEDIUM,
            Quality::Low => PixelFormat::LOW,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncodingPreset {
    /// ZRLE 우선.
    Auto,
    /// 압축을 쓰지 않는 호환 모드(Hextile·RRE·Raw).
    Compatible,
}

#[derive(Clone)]
pub struct ConnectOptions {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    pub quality: Quality,
    pub encodings: EncodingPreset,
    /// 다른 클라이언트와 세션을 공유할지 여부.
    pub shared: bool,
    pub connect_timeout: Duration,
    /// 원격 커서 모양을 따로 받을지 여부.
    pub cursor_updates: bool,
    pub recovered: crate::recovered::RecoveredOptions,
}

impl fmt::Debug for ConnectOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectOptions")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("password", &"[redacted]")
            .field("quality", &self.quality)
            .finish_non_exhaustive()
    }
}
impl ConnectOptions {
    pub fn new(host: impl Into<String>, port: u16) -> ConnectOptions {
        ConnectOptions {
            host: host.into(),
            port,
            username: String::new(),
            password: String::new(),
            quality: Quality::Full,
            encodings: EncodingPreset::Auto,
            shared: true,
            connect_timeout: Duration::from_secs(10),
            cursor_updates: true,
            recovered: crate::recovered::RecoveredOptions::session(true, true, true),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ServerInfo {
    pub name: String,
    pub width: usize,
    pub height: usize,
    /// 서버가 밝힌 프로토콜 버전(major, minor).
    pub version: (u32, u32),
    pub security_types: Vec<u8>,
    pub security_used: u8,
    pub auth_backend: String,
    pub recovered_options: crate::recovered::RecoveredOptions,
    /// 서버의 원래 픽셀 형식(참고용).
    pub native_format: PixelFormat,
}

/// 원격 커서 모양. `pixels`는 `0xAARRGGBB`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CursorShape {
    pub width: usize,
    pub height: usize,
    pub hot_x: usize,
    pub hot_y: usize,
    pub pixels: Vec<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerEvent {
    /// 프레임버퍼의 해당 영역이 갱신됨.
    Update(Rect),
    /// 원격 화면 크기가 바뀜.
    Resize {
        width: usize,
        height: usize,
    },
    Bell,
    /// 원격 클립보드 텍스트.
    CutText(String),
    Cursor(CursorShape),
}

/// 서버로 메시지를 보내는 쪽. 복제해서 여러 스레드에서 쓸 수 있다.
#[derive(Clone)]
pub struct Writer {
    stream: Arc<Mutex<TcpStream>>,
}

impl Writer {
    fn lock(&self) -> MutexGuard<'_, TcpStream> {
        self.stream.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn send(&self, bytes: &[u8]) -> io::Result<()> {
        self.lock().write_all(bytes)
    }

    pub fn set_pixel_format(&self, pf: &PixelFormat) -> io::Result<()> {
        let mut m = [0u8; 20];
        m[4..].copy_from_slice(&pf.to_bytes());
        self.send(&m)
    }

    pub fn set_encodings(&self, encodings: &[i32]) -> io::Result<()> {
        let mut m = vec![2u8, 0];
        m.extend_from_slice(&(encodings.len() as u16).to_be_bytes());
        for e in encodings {
            m.extend_from_slice(&e.to_be_bytes());
        }
        self.send(&m)
    }

    pub fn request_update(&self, incremental: bool, r: &Rect) -> io::Result<()> {
        let mut m = [0u8; 10];
        m[0] = 3;
        m[1] = incremental as u8;
        m[2..4].copy_from_slice(&(r.x as u16).to_be_bytes());
        m[4..6].copy_from_slice(&(r.y as u16).to_be_bytes());
        m[6..8].copy_from_slice(&(r.w as u16).to_be_bytes());
        m[8..10].copy_from_slice(&(r.h as u16).to_be_bytes());
        self.send(&m)
    }

    pub fn key(&self, down: bool, keysym: u32) -> io::Result<()> {
        let mut m = [0u8; 8];
        m[0] = 4;
        m[1] = down as u8;
        m[4..].copy_from_slice(&keysym.to_be_bytes());
        self.send(&m)
    }

    /// `buttons`: 비트 0=왼쪽, 1=가운데, 2=오른쪽, 3/4=휠 위/아래, 5/6=휠 왼쪽/오른쪽.
    pub fn pointer(&self, buttons: u8, x: u16, y: u16) -> io::Result<()> {
        let mut m = [0u8; 6];
        m[0] = 5;
        m[1] = buttons;
        m[2..4].copy_from_slice(&x.to_be_bytes());
        m[4..6].copy_from_slice(&y.to_be_bytes());
        self.send(&m)
    }

    /// 표준 Latin-1 클립보드. 표현할 수 없는 문자는 손실 전송하지 않고 거부한다.
    pub fn cut_text(&self, text: &str) -> io::Result<()> {
        if text.chars().any(|c| c as u32 > 255) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "표준 클립보드 문자 범위 밖입니다",
            ));
        }
        let bytes: Vec<u8> = text
            .chars()
            .filter(|c| *c != '\r')
            .map(|c| {
                if (c as u32) < 256 {
                    c as u32 as u8
                } else {
                    b'?'
                }
            })
            .collect();
        let mut m = vec![6u8, 0, 0, 0];
        m.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        m.extend_from_slice(&bytes);
        self.send(&m)
    }

    /// 연결을 끊는다. 읽기 스레드는 오류로 깨어난다.
    pub fn shutdown(&self) {
        let _ = self.lock().shutdown(Shutdown::Both);
    }
}

/// 서버 메시지를 읽어 프레임버퍼에 반영하는 쪽.
pub struct Reader {
    stream: BufReader<TcpStream>,
    writer: Writer,
    fb: Arc<Mutex<Framebuffer>>,
    conv: Converter,
    zlib: Decompress,
    zrle: Decompress,
    bytes: Vec<u8>,
    inflated: Vec<u8>,
    pixels: Vec<u32>,
    /// 다음 갱신 요청을 전체(비증분)로 보낼지 여부.
    need_full: bool,
    /// 갱신을 받은 뒤 다음 요청을 자동으로 보낼지 여부.
    pub auto_request: bool,
}

fn parse_version(line: &[u8; 12]) -> Result<(u32, u32)> {
    let bad = || RfbError::Protocol("VNC(RFB) 서버가 아닙니다".into());
    if &line[..4] != b"RFB " || line[7] != b'.' || line[11] != b'\n' {
        return Err(bad());
    }
    let num = |s: &[u8]| -> Result<u32> {
        std::str::from_utf8(s)
            .ok()
            .and_then(|s| s.parse().ok())
            .ok_or_else(bad)
    };
    Ok((num(&line[4..7])?, num(&line[8..11])?))
}

fn read_u8(r: &mut impl Read) -> io::Result<u8> {
    let mut b = [0u8; 1];
    r.read_exact(&mut b)?;
    Ok(b[0])
}

fn read_u16(r: &mut impl Read) -> io::Result<u16> {
    let mut b = [0u8; 2];
    r.read_exact(&mut b)?;
    Ok(u16::from_be_bytes(b))
}

fn read_u32(r: &mut impl Read) -> io::Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_be_bytes(b))
}

fn read_text(r: &mut impl Read) -> Result<Vec<u8>> {
    let len = read_u32(r)? as usize;
    if len > MAX_TEXT {
        return Err(RfbError::Protocol(
            "서버가 보낸 텍스트가 너무 큽니다".into(),
        ));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    Ok(buf)
}

/// 서버 텍스트를 문자열로 바꾼다. UTF-8이 아니면 Latin-1로 해석한다.
fn decode_text(bytes: Vec<u8>) -> String {
    match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) => e.into_bytes().iter().map(|&b| b as char).collect(),
    }
}

fn read_failure_reason(s: &mut impl Read) -> String {
    match read_text(s) {
        Ok(b) if !b.is_empty() => decode_text(b),
        _ => String::new(),
    }
}

/// 서버의 보안 유형 목록만 조회한다(인증을 시도하지 않음).
pub fn probe(host: &str, port: u16, timeout: Duration) -> Result<((u32, u32), Vec<u8>)> {
    let mut s = open_socket(host, port, timeout)?;
    let (version, types) = negotiate_version(&mut s)?;
    let _ = s.shutdown(Shutdown::Both);
    Ok((version, types))
}

fn open_socket(host: &str, port: u16, timeout: Duration) -> Result<TcpStream> {
    let addrs: Vec<_> = (host, port)
        .to_socket_addrs()
        .map_err(|_| RfbError::Protocol(format!("주소를 찾을 수 없습니다: {host}")))?
        .collect();
    let mut last: Option<io::Error> = None;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(s) => {
                s.set_nodelay(true)?;
                s.set_read_timeout(Some(Duration::from_secs(30)))?;
                s.set_write_timeout(Some(Duration::from_secs(30)))?;
                return Ok(s);
            }
            Err(e) => last = Some(e),
        }
    }
    Err(match last {
        Some(e) => RfbError::Io(e),
        None => RfbError::Protocol(format!("주소를 찾을 수 없습니다: {host}")),
    })
}

/// 버전을 교환하고 서버가 제시한 보안 유형 목록을 돌려준다.
fn negotiate_version(s: &mut TcpStream) -> Result<((u32, u32), Vec<u8>)> {
    let mut line = [0u8; 12];
    s.read_exact(&mut line)?;
    let version = parse_version(&line)?;
    if version.0 != 3 || version.1 < 3 {
        return Err(RfbError::Protocol(format!(
            "지원하지 않는 프로토콜 버전입니다: {}.{}",
            version.0, version.1
        )));
    }
    // macOS는 003.889를 밝히지만 표준 3.8 절차로 동작한다.
    let reply: &[u8; 12] = match version.1 {
        0..=6 => b"RFB 003.003\n",
        7 => b"RFB 003.007\n",
        _ => b"RFB 003.008\n",
    };
    s.write_all(reply)?;

    let types = if version.1 < 7 {
        match read_u32(s)? {
            0 => {
                let reason = read_failure_reason(s);
                return Err(RfbError::Auth(format!(
                    "서버가 연결을 거부했습니다. {reason}"
                )));
            }
            t if t < 256 => vec![t as u8],
            _ => return Err(RfbError::Protocol("보안 유형이 잘못되었습니다".into())),
        }
    } else {
        let n = read_u8(s)? as usize;
        if n == 0 {
            let reason = read_failure_reason(s);
            return Err(RfbError::Auth(format!(
                "서버가 연결을 거부했습니다. {reason}"
            )));
        }
        let mut types = vec![0u8; n];
        s.read_exact(&mut types)?;
        types
    };
    Ok((version, types))
}

fn choose_security(types: &[u8], opts: &ConnectOptions) -> Result<u8> {
    let has = |t: u8| types.contains(&t);
    if has(SEC_NONE) && opts.username.is_empty() && opts.password.is_empty() {
        return Ok(SEC_NONE);
    }
    if has(SEC_ARD) && !opts.username.is_empty() {
        return Ok(SEC_ARD);
    }
    if has(SEC_VNC) && opts.username.is_empty() && !opts.password.is_empty() {
        return Ok(SEC_VNC);
    }
    if has(SEC_ARD) && has(SEC_VNC) {
        return Err(RfbError::Auth(
            "Mac 사용자 이름과 암호를 입력하세요. (Mac에 VNC 전용 암호를 설정했다면 사용자 이름을 비우고 그 암호만 입력해도 됩니다.)".into(),
        ));
    }
    if has(SEC_ARD) {
        return Err(RfbError::Auth(
            "Mac 사용자 이름과 암호를 입력하세요.".into(),
        ));
    }
    if has(SEC_VNC) {
        if opts.password.is_empty() {
            return Err(RfbError::Auth("VNC 암호를 입력하세요.".into()));
        }
        // 사용자 이름을 넣었지만 서버가 VNC 암호만 받는 경우.
        return Ok(SEC_VNC);
    }
    Err(RfbError::Auth(format!(
        "서버가 제시한 인증 방식({types:?})을 지원하지 않습니다."
    )))
}

fn authenticate(
    s: &mut TcpStream,
    kind: u8,
    version: (u32, u32),
    opts: &ConnectOptions,
) -> Result<&'static str> {
    let mut backend = "rfb";
    match kind {
        SEC_NONE => {
            if version.1 < 8 {
                return Ok("none");
            }
        }
        SEC_VNC => {
            let mut challenge = [0u8; 16];
            s.read_exact(&mut challenge)?;
            s.write_all(&auth::vnc_response(&challenge, &opts.password))?;
        }
        SEC_ARD => {
            let generator = read_u16(s)?;
            let key_len = read_u16(s)? as usize;
            if !(64..=1024).contains(&key_len) {
                return Err(RfbError::Protocol(
                    "서버의 ARD 키 길이가 올바르지 않습니다".into(),
                ));
            }
            let mut prime = vec![0u8; key_len];
            s.read_exact(&mut prime)?;
            let mut peer = vec![0u8; key_len];
            s.read_exact(&mut peer)?;
            let r = crate::recovered::ard_response(
                generator,
                &prime,
                &peer,
                &opts.username,
                &opts.password,
            )?;
            backend = r.backend;
            s.write_all(&r.bytes)?;
        }
        _ => unreachable!("choose_security가 지원 유형만 고른다"),
    }
    match read_u32(s)? {
        0 => Ok(backend),
        code => {
            let reason = if version.1 >= 8 {
                read_failure_reason(s)
            } else {
                String::new()
            };
            let base = match (code, kind) {
                (2, _) => "인증 시도가 너무 많습니다. 잠시 후 다시 시도하세요.",
                (_, SEC_ARD) => "인증에 실패했습니다. Mac 사용자 이름과 암호를 확인하세요.",
                _ => "인증에 실패했습니다. 암호를 확인하세요.",
            };
            Err(RfbError::Auth(if reason.is_empty() {
                base.to_string()
            } else {
                format!("{base} ({reason})")
            }))
        }
    }
}

/// 서버에 접속해 인증을 마치고 읽기/쓰기 핸들을 돌려준다.
pub fn connect(opts: &ConnectOptions) -> Result<(Reader, Writer, ServerInfo)> {
    opts.recovered.validate_standard_transport()?;
    let mut s = open_socket(&opts.host, opts.port, opts.connect_timeout)?;
    let (version, security_types) = negotiate_version(&mut s)?;

    let kind = if version.1 < 7 {
        // 3.3에서는 서버가 유형을 정한다.
        match security_types[0] {
            SEC_NONE => SEC_NONE,
            SEC_VNC => {
                if opts.password.is_empty() {
                    return Err(RfbError::Auth("VNC 암호를 입력하세요.".into()));
                }
                SEC_VNC
            }
            t => {
                return Err(RfbError::Auth(format!(
                    "서버가 제시한 인증 방식([{t}])을 지원하지 않습니다."
                )))
            }
        }
    } else {
        let kind = choose_security(&security_types, opts)?;
        s.write_all(&[kind])?;
        kind
    };
    let auth_backend = if version.1 < 7 && kind == SEC_NONE {
        "none"
    } else {
        authenticate(&mut s, kind, version, opts)?
    };

    s.write_all(&[opts.shared as u8])?;
    let width = read_u16(&mut s)? as usize;
    let height = read_u16(&mut s)? as usize;
    let mut pf = [0u8; 16];
    s.read_exact(&mut pf)?;
    let native_format = PixelFormat::parse(&pf);
    let name = decode_text(read_text(&mut s)?);
    if width > MAX_DIMENSION || height > MAX_DIMENSION {
        return Err(RfbError::Protocol(format!(
            "화면 크기가 너무 큽니다: {width}x{height}"
        )));
    }

    s.set_read_timeout(None)?;
    let write_half = s.try_clone()?;
    let writer = Writer {
        stream: Arc::new(Mutex::new(write_half)),
    };

    let format = opts.quality.pixel_format();
    let conv = Converter::new(format)?;
    writer.set_pixel_format(&format)?;
    let mut encodings: Vec<i32> = match opts.encodings {
        EncodingPreset::Auto => vec![
            ENC_ZRLE,
            ENC_ZLIB,
            ENC_HEXTILE,
            ENC_COPYRECT,
            ENC_RRE,
            ENC_RAW,
        ],
        EncodingPreset::Compatible => vec![ENC_HEXTILE, ENC_COPYRECT, ENC_RRE, ENC_RAW],
    };
    if opts.cursor_updates {
        encodings.push(ENC_CURSOR);
    }
    encodings.push(ENC_DESKTOP_SIZE);
    writer.set_encodings(&encodings)?;
    writer.request_update(false, &Rect::new(0, 0, width, height))?;

    let reader = Reader {
        stream: BufReader::with_capacity(256 * 1024, s),
        writer: writer.clone(),
        fb: Arc::new(Mutex::new(Framebuffer::new(width, height))),
        conv,
        zlib: Decompress::new(true),
        zrle: Decompress::new(true),
        bytes: Vec::new(),
        inflated: Vec::new(),
        pixels: Vec::new(),
        need_full: false,
        auto_request: true,
    };
    let info = ServerInfo {
        name,
        width,
        height,
        version,
        security_types,
        security_used: kind,
        auth_backend: auth_backend.into(),
        recovered_options: opts.recovered,
        native_format,
    };
    Ok((reader, writer, info))
}

impl Reader {
    /// 화면 사본. 그리기 스레드와 공유한다.
    pub fn framebuffer(&self) -> Arc<Mutex<Framebuffer>> {
        self.fb.clone()
    }

    fn fb_lock(&self) -> MutexGuard<'_, Framebuffer> {
        self.fb.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 서버 메시지 하나를 읽어 처리한다. 연결이 끊기면 오류를 돌려준다.
    pub fn poll(&mut self, on: &mut dyn FnMut(ServerEvent)) -> Result<()> {
        match read_u8(&mut self.stream)? {
            0 => {
                read_u8(&mut self.stream)?;
                let count = read_u16(&mut self.stream)?;
                for _ in 0..count {
                    let x = read_u16(&mut self.stream)? as usize;
                    let y = read_u16(&mut self.stream)? as usize;
                    let w = read_u16(&mut self.stream)? as usize;
                    let h = read_u16(&mut self.stream)? as usize;
                    let encoding = read_u32(&mut self.stream)? as i32;
                    self.rect(Rect::new(x, y, w, h), encoding, on)?;
                }
                if self.auto_request {
                    self.request_next()?;
                }
            }
            1 => {
                // 색상표: 트루컬러만 쓰므로 건너뛴다.
                read_u8(&mut self.stream)?;
                read_u16(&mut self.stream)?;
                let n = read_u16(&mut self.stream)? as u64;
                io::copy(&mut (&mut self.stream).take(n * 6), &mut io::sink())?;
            }
            2 => on(ServerEvent::Bell),
            3 => {
                let mut pad = [0u8; 3];
                self.stream.read_exact(&mut pad)?;
                let text = decode_text(read_text(&mut self.stream)?);
                on(ServerEvent::CutText(text));
            }
            other => {
                return Err(RfbError::Protocol(format!(
                    "알 수 없는 서버 메시지입니다: {other}"
                )))
            }
        }
        Ok(())
    }

    /// 다음 화면 갱신을 요청한다.
    pub fn request_next(&mut self) -> Result<()> {
        let (w, h) = {
            let fb = self.fb_lock();
            (fb.width, fb.height)
        };
        let incremental = !std::mem::take(&mut self.need_full);
        self.writer
            .request_update(incremental, &Rect::new(0, 0, w, h))?;
        Ok(())
    }

    fn rect(&mut self, r: Rect, encoding: i32, on: &mut dyn FnMut(ServerEvent)) -> Result<()> {
        match encoding {
            ENC_DESKTOP_SIZE => {
                if r.w > MAX_DIMENSION || r.h > MAX_DIMENSION {
                    return Err(RfbError::Protocol("화면 크기가 너무 큽니다".into()));
                }
                self.fb_lock().resize(r.w, r.h);
                self.need_full = true;
                on(ServerEvent::Resize {
                    width: r.w,
                    height: r.h,
                });
                return Ok(());
            }
            ENC_CURSOR => {
                let shape = self.cursor(r)?;
                on(ServerEvent::Cursor(shape));
                return Ok(());
            }
            _ => {}
        }
        if !self.fb_lock().contains(&r) {
            return Err(RfbError::Protocol(format!(
                "화면 범위를 벗어난 갱신입니다: {}x{}+{}+{}",
                r.w, r.h, r.x, r.y
            )));
        }
        match encoding {
            ENC_RAW => self.raw(r)?,
            ENC_COPYRECT => self.copy_rect(r)?,
            ENC_RRE => self.rre(r)?,
            ENC_HEXTILE => self.hextile(r)?,
            ENC_ZLIB => self.zlib(r)?,
            ENC_ZRLE => self.zrle(r)?,
            other => {
                return Err(RfbError::Protocol(format!(
                    "지원하지 않는 인코딩입니다: {other}"
                )))
            }
        }
        if !r.is_empty() {
            on(ServerEvent::Update(r));
        }
        Ok(())
    }
}

fn compressed_len(r: &mut impl Read) -> Result<usize> {
    let len = read_u32(r)? as usize;
    if len > MAX_COMPRESSED {
        return Err(RfbError::Protocol("압축 데이터가 너무 큽니다".into()));
    }
    Ok(len)
}
