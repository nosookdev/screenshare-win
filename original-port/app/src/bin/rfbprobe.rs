//! 명령줄 점검 도구: 서버의 인증 방식을 조회하거나 화면 한 장을 PNG로 저장한다.
//!
//!   rfbprobe <호스트[:포트]>
//!   rfbprobe <호스트[:포트]> --snapshot out.png [--user 이름] [--quality full|medium|low] [--compat]
//!
//! 암호는 환경 변수 RFB_PASSWORD 또는 실행 중 입력으로 받는다(명령줄 인자로 받지 않는다).

use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use screenshare_core::config::parse_target;
use screenshare_core::rfb::{self, ConnectOptions, EncodingPreset, Quality, ServerEvent};

fn security_name(t: u8) -> &'static str {
    match t {
        1 => "인증 없음",
        2 => "VNC 암호",
        30 => "macOS 계정 (Diffie-Hellman)",
        31 | 32 => "Apple 확장",
        33 | 35 | 36 => "Apple 확장 (최신 Mac 전용)",
        _ => "기타",
    }
}

#[cfg(windows)]
struct ConsoleEcho {
    handle: windows_sys::Win32::Foundation::HANDLE,
    mode: u32,
}
#[cfg(windows)]
impl ConsoleEcho {
    fn disable() -> Option<Self> {
        use windows_sys::Win32::System::Console::*;
        unsafe {
            let h = GetStdHandle(STD_INPUT_HANDLE);
            let mut mode = 0;
            if GetConsoleMode(h, &mut mode) == 0
                || SetConsoleMode(h, mode & !ENABLE_ECHO_INPUT) == 0
            {
                return None;
            }
            Some(Self { handle: h, mode })
        }
    }
}
#[cfg(windows)]
impl Drop for ConsoleEcho {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::System::Console::SetConsoleMode(self.handle, self.mode);
        }
    }
}
fn read_password() -> io::Result<String> {
    if let Ok(p) = std::env::var("RFB_PASSWORD") {
        return Ok(p);
    }
    eprint!("암호: ");
    io::stderr().flush()?;
    #[cfg(unix)]
    let _ = std::process::Command::new("stty").arg("-echo").status();
    #[cfg(windows)]
    let _echo = ConsoleEcho::disable();
    let mut line = String::new();
    let result = io::stdin().read_line(&mut line);
    #[cfg(unix)]
    let _ = std::process::Command::new("stty").arg("echo").status();
    eprintln!();
    result?;
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut target = None;
    let mut snapshot = None;
    let mut user = String::new();
    let mut quality = Quality::Full;
    let mut encodings = EncodingPreset::Auto;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = || {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{arg} 뒤에 값이 필요합니다"))
        };
        match arg.as_str() {
            "--snapshot" => snapshot = Some(value()?),
            "--user" => user = value()?,
            "--quality" => {
                quality = match value()?.as_str() {
                    "full" => Quality::Full,
                    "medium" => Quality::Medium,
                    "low" => Quality::Low,
                    other => return Err(format!("알 수 없는 품질: {other}")),
                }
            }
            "--compat" => encodings = EncodingPreset::Compatible,
            a if a.starts_with("--") => return Err(format!("알 수 없는 옵션: {a}")),
            a => target = Some(a.to_string()),
        }
    }
    let target =
        target.ok_or("사용법: rfbprobe <호스트[:포트]> [--snapshot out.png --user 이름]")?;
    let t = parse_target(&target).ok_or_else(|| format!("주소를 해석할 수 없습니다: {target}"))?;

    let Some(path) = snapshot else {
        let (version, types) =
            rfb::probe(&t.host, t.port, Duration::from_secs(10)).map_err(|e| e.to_string())?;
        println!("서버: {}:{}", t.host, t.port);
        println!("프로토콜 버전: {}.{:03}", version.0, version.1);
        println!("인증 방식:");
        for ty in &types {
            let supported = matches!(*ty, 1 | 2 | 30);
            println!(
                "  {:>3}  {}{}",
                ty,
                security_name(*ty),
                if supported { "  ← 지원" } else { "" }
            );
        }
        return Ok(());
    };

    let mut opts = ConnectOptions::new(t.host.clone(), t.port);
    opts.username = if user.is_empty() {
        t.username.unwrap_or_default()
    } else {
        user
    };
    opts.password = read_password().map_err(|e| e.to_string())?;
    opts.quality = quality;
    opts.encodings = encodings;
    opts.cursor_updates = false;

    let started = Instant::now();
    let (mut reader, writer, info) = rfb::connect(&opts).map_err(|e| e.to_string())?;
    println!("연결됨: \"{}\" {}x{}", info.name, info.width, info.height);
    println!(
        "프로토콜 {}.{:03}, 인증 유형 {} 사용 (제시: {:?})",
        info.version.0, info.version.1, info.security_used, info.security_types
    );
    println!("인증 계산 경로: {}", info.auth_backend);
    println!("서버 기본 픽셀 형식: {:?}", info.native_format);

    reader.auto_request = false;
    let fb = reader.framebuffer();
    let mut covered = 0usize;
    let mut rects = 0usize;
    let total = info.width * info.height;
    while covered < total {
        let mut resized = false;
        reader
            .poll(&mut |ev| match ev {
                ServerEvent::Update(r) => {
                    covered += r.w * r.h;
                    rects += 1;
                }
                ServerEvent::Resize { .. } => resized = true,
                _ => {}
            })
            .map_err(|e| e.to_string())?;
        if resized {
            break;
        }
        if covered < total {
            reader.request_next().map_err(|e| e.to_string())?;
        }
    }
    writer.shutdown();
    println!(
        "첫 화면 수신: 사각형 {rects}개, {:.2}초",
        started.elapsed().as_secs_f64()
    );

    let fb = fb.lock().unwrap();
    let mut rgb = Vec::with_capacity(fb.width * fb.height * 3);
    for p in &fb.data {
        rgb.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8]);
    }
    let file = File::create(&path).map_err(|e| format!("{path}: {e}"))?;
    let mut enc = png::Encoder::new(BufWriter::new(file), fb.width as u32, fb.height as u32);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()
        .and_then(|mut w| w.write_image_data(&rgb))
        .map_err(|e| e.to_string())?;
    println!("저장: {path}");
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("오류: {e}");
            ExitCode::FAILURE
        }
    }
}
