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

fn write_log(text: &str) {
    if let Ok(path) = std::env::var("FAKE_OPENSSH_LOG") {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = f.write_all(text.as_bytes());
        }
    }
}

/// 클립보드 중계 흉내: 준비 신호와 "Mac에서 복사한 글" 한 줄을 내고,
/// 앱이 보내오는 줄은 풀어서 길이와 기대값 일치 여부만 기록한다.
fn bridge(args: &[String]) {
    use screenshare_core::transfer::{b64_decode, b64_encode};
    use std::io::BufRead;
    let asked = std::env::var("SSH_ASKPASS").map(|h| ask(&h, "kim@mac's password: ")).unwrap_or_default();
    write_log(&format!("BRIDGE 시작 인자 {}개 | PASSWORD {asked}\n", args.len()));
    println!("R");
    let text = std::env::var("FAKE_BRIDGE_TEXT").unwrap_or_else(|_| "Mac에서 복사한 글 ✓".into());
    println!("C {}", b64_encode(text.as_bytes()));
    let _ = std::io::stdout().flush();
    let expect = std::env::var("FAKE_BRIDGE_EXPECT").unwrap_or_default();
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        let decoded = b64_decode(&line).map(|b| String::from_utf8_lossy(&b).to_string());
        match decoded {
            Some(t) => write_log(&format!(
                "BRIDGE 받음 {}자 | 기대값과 같음 {}\n",
                t.chars().count(),
                t == expect
            )),
            None => write_log("BRIDGE 받음: 해석 불가\n"),
        }
    }
    write_log("BRIDGE 입력 닫힘\nEND\n");
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-V") {
        let version = std::env::var("FAKE_OPENSSH_VERSION").unwrap_or_else(|_| "9.5p1".into());
        eprintln!("OpenSSH_for_Windows_{version}, LibreSSL 3.8.2");
        return;
    }
    if args.iter().any(|a| a.contains("pbcopy")) {
        bridge(&args);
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
