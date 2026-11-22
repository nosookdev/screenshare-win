//! 화면 공유 클라이언트(Windows GUI).
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod win;

fn main() {
    #[cfg(windows)]
    std::process::exit(win::run());

    #[cfg(not(windows))]
    {
        eprintln!("이 프로그램의 화면(GUI)은 Windows 전용입니다.");
        eprintln!("프로토콜 시험은 `cargo run --bin rfbprobe -- <호스트>`를 사용하세요.");
        std::process::exit(2);
    }
}
