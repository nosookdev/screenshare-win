//! Windows 화면(GUI). Win32 API를 직접 사용한다.

mod connect;
mod cred;
mod dialog;
#[cfg(feature = "selftest")]
mod e2e;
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
    LoadIconW, MessageBoxW, HICON, MESSAGEBOX_STYLE,
};

use screenshare_core::config::Config;

pub const APP_TITLE: &str = "화면 공유 포트";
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

fn config_path() -> PathBuf {
    #[cfg(feature = "selftest")]
    if let Some(p) = e2e::directory() {
        return p.join("qa-config.json");
    }
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("ScreenSharingPort").join("config.json")
}

pub fn run() -> i32 {
    #[cfg(feature = "selftest")]
    e2e::watchdog();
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
    #[cfg(feature = "selftest")]
    if e2e::active() {
        config = Config::default();
        initial = Some("127.0.0.1:15999".into());
        auto_connect = true;
        config.settings.grab_system_keys = false;
        config.settings.clipboard_sync = false;
        config.settings.view_only = false;
    }
    loop {
        let auto = std::mem::take(&mut auto_connect);
        let Some(start) = connect::show(&mut config, &path, initial.take(), auto) else {
            return 0;
        };
        session::run(start, &mut config, &path);
        #[cfg(feature = "selftest")]
        if e2e::active() {
            return 0;
        }
    }
}
