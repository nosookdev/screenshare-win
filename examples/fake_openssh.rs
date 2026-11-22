//! 시험용 가짜 OpenSSH. `scp.exe`와 `ssh.exe`라는 이름으로 복사해 쓴다.
//!
//! 실제 전송은 하지 않는다. 앱이 넘긴 인자와, 암호 도우미(SSH_ASKPASS)가
//! 돌려준 답을 FAKE_OPENSSH_LOG 파일에 적는다. Windows용 OpenSSH가 없는
//! 환경(Wine)에서 앱의 실행·암호 전달 흐름을 확인하는 용도다.
//!
//! FAKE_OPENSSH_FAIL이 있으면 실제 scp처럼 오류를 내고 실패한다.

use std::io::Write;
use std::process::{Command, Stdio};

fn ask(helper: &str, prompt: &str) -> String {
    match Command::new(helper).arg(prompt).stdin(Stdio::null()).output() {
        Ok(o) => format!(
            "exit={} stdout={:?}",
            o.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&o.stdout).trim_end()
        ),
        Err(e) => format!("실행 실패: {e}"),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-V") {
        let version = std::env::var("FAKE_OPENSSH_VERSION").unwrap_or_else(|_| "9.5p1".into());
        eprintln!("OpenSSH_for_Windows_{version}, LibreSSL 3.8.2");
        return;
    }
    let mut log = String::new();
    for a in &args {
        log.push_str(&format!("ARG {a}\n"));
    }
    for key in ["SSH_ASKPASS", "SSH_ASKPASS_REQUIRE", "DISPLAY"] {
        log.push_str(&format!("ENV {key}={}\n", std::env::var(key).unwrap_or_default()));
    }
    if let Ok(helper) = std::env::var("SSH_ASKPASS") {
        log.push_str(&format!("PASSWORD {}\n", ask(&helper, "kim@192.168.0.5's password: ")));
        log.push_str(&format!(
            "HOSTKEY {}\n",
            ask(&helper, "Are you sure you want to continue connecting (yes/no/[fingerprint])? ")
        ));
    }
    if args.iter().any(|a| a.contains("pbpaste")) {
        // 실제 Mac의 pbpaste처럼 클립보드 글자를 표준 출력으로 낸다.
        let text = std::env::var("FAKE_PBPASTE")
            .unwrap_or_else(|_| "/Users/kim/Documents/회의록 11월.docx".into());
        print!("{text}");
        log.push_str("PBPASTE 응답함\n");
    }
    log.push_str("END\n");
    if let Ok(path) = std::env::var("FAKE_OPENSSH_LOG") {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = f.write_all(log.as_bytes());
        }
    }
    if std::env::var("FAKE_OPENSSH_FAIL").is_ok() {
        eprintln!("ssh: connect to host 192.168.0.5 port 22: Connection refused");
        eprintln!("scp: Connection closed");
        std::process::exit(255);
    }
}
