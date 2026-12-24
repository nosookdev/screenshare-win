//! 화면 공유 클라이언트(Windows GUI).
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod win;

fn main() {
    // 파일 전송 중 scp가 암호를 물으면 이 프로그램이 다시 실행되어 답한다.
    #[cfg(windows)]
    if let Ok(secret) = std::env::var(win::ASKPASS_SECRET_ENV) {
        let prompt = std::env::args().nth(1).unwrap_or_default();
        if screenshare_core::transfer::is_host_key_prompt(&prompt) {
            let accepted = win::confirm_host_key(&prompt);
            println!("{}", if accepted { "yes" } else { "no" });
            std::process::exit(if accepted { 0 } else { 1 });
        }
        match screenshare_core::transfer::askpass_reply(&prompt, &secret) {
            Some(answer) => {
                println!("{answer}");
                std::process::exit(0);
            }
            None => std::process::exit(1),
        }
    }

    #[cfg(windows)]
    std::process::exit(win::run());

    #[cfg(not(windows))]
    {
        eprintln!("이 프로그램의 화면(GUI)은 Windows 전용입니다.");
        eprintln!("프로토콜 시험은 `cargo run --bin rfbprobe -- <호스트>`를 사용하세요.");
        std::process::exit(2);
    }
}
