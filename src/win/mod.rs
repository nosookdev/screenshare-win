//! Windows 화면(GUI). Win32 API를 직접 사용한다.

mod connect;
mod cred;
mod clipbridge;
mod dialog;
mod files;
mod keyboard;
#[cfg(feature = "selftest")]
mod selftest;
mod session;

use std::path::PathBuf;
use std::ptr::null;

use windows_sys::Win32::Foundation::{HINSTANCE, HWND};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::{
    InitCommonControlsEx, ICC_STANDARD_CLASSES, INITCOMMONCONTROLSEX,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    LoadIconW, MessageBoxW, HICON, IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_SETFOREGROUND,
    MB_TOPMOST, MB_YESNO, MESSAGEBOX_STYLE,
};

use screenshare_core::config::Config;

pub use files::SECRET_ENV as ASKPASS_SECRET_ENV;

pub const APP_TITLE: &str = "화면 공유";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// 제목 표시줄에 쓰는 이름. 어느 빌드인지 바로 알 수 있게 버전을 붙인다.
pub fn titled() -> String {
    format!("{APP_TITLE} v{APP_VERSION}")
}
/// 리소스 파일(app.rc)의 아이콘 ID.
const ICON_ID: usize = 1;

/// 널 종료 UTF-16 문자열.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 널 종료(또는 전체) UTF-16 버퍼를 문자열로.
pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

pub fn hinstance() -> HINSTANCE {
    unsafe { GetModuleHandleW(null()) }
}

pub fn app_icon() -> HICON {
    unsafe { LoadIconW(hinstance(), ICON_ID as *const u16) }
}

pub fn message_box(owner: HWND, text: &str, style: MESSAGEBOX_STYLE) -> i32 {
    let text = wide(text);
    let title = wide(APP_TITLE);
    unsafe { MessageBoxW(owner, text.as_ptr(), title.as_ptr(), style) }
}

/// 처음 보는 Mac의 지문을 보여 주고 연결할지 묻는다(암호 도우미로 실행됐을 때).
pub fn confirm_host_key(prompt: &str) -> bool {
    let shown = screenshare_core::transfer::host_key_fingerprint(prompt).unwrap_or(prompt);
    let text = format!(
        "처음 연결하는 Mac입니다. 아래 지문이 그 Mac의 것과 같은지 확인하세요.\n\n{shown}\n\n\
         Mac의 터미널에서 다음 명령으로 볼 수 있습니다. 화면에 나온 종류(ED25519, ECDSA, RSA) 중 하나와 같으면 됩니다.\n\
         for f in /etc/ssh/ssh_host_*_key.pub; do ssh-keygen -lf $f; done\n\n\
         지문이 다르면 다른 컴퓨터가 끼어든 것일 수 있습니다. 이 Mac을 신뢰하고 연결할까요?"
    );
    message_box(
        std::ptr::null_mut(),
        &text,
        MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2 | MB_SETFOREGROUND | MB_TOPMOST,
    ) == IDYES
}

fn config_path() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("ScreenShareWin").join("config.json")
}

pub fn run() -> i32 {
    unsafe {
        let icc = INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_STANDARD_CLASSES,
        };
        InitCommonControlsEx(&icc);
    }
    let path = config_path();
    let mut config = Config::load(&path);
    // 명령줄: ScreenShare.exe [주소 또는 vnc://…] [--connect]
    // 주소는 입력란에 미리 채우고, --connect가 있으면 바로 연결을 시도한다.
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut auto_connect = args.iter().any(|a| a == "--connect");
    let mut initial = args.into_iter().find(|a| !a.starts_with("--"));
    loop {
        let auto = std::mem::take(&mut auto_connect);
        let Some(start) = connect::show(&mut config, &path, initial.take(), auto) else {
            return 0;
        };
        session::run(start, &mut config, &path);
    }
}
