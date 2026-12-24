//! 파일 전송: Mac의 "원격 로그인"(SSH)과 Windows에 기본 포함된 OpenSSH `scp`를 쓴다.
//!
//! 여기에는 명령줄 인자 조립과 문자열 해석처럼 운영체제와 무관한 부분만 둔다.
//! Mac에 따로 설치할 것은 없고, 전송 내용은 SSH로 암호화된다.

use std::fs;
use std::path::{Path, PathBuf};

use unicode_normalization::UnicodeNormalization;

/// 한글 자모가 풀린 이름(ㅎㅏㄴㄱㅡㄹ)을 합친 형태(한글)로 바꾼다.
///
/// macOS는 파일 이름을 자모를 풀어서(NFD) 저장하고 Windows는 합친 형태(NFC)를
/// 쓴다. Mac에서 받은 이름을 그대로 두면 Windows에서 자모가 흩어져 보인다.
pub fn nfc(name: &str) -> String {
    name.nfc().collect()
}

/// 같은 이름의 폴더가 이미 있을 때 쓸, 겹치지 않는 이름.
fn unused_sibling(target: &Path) -> PathBuf {
    let name = target.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
    (2..)
        .map(|i| target.with_file_name(format!("{name} ({i})")))
        .find(|p| !p.exists())
        .unwrap_or_else(|| target.to_path_buf())
}

/// 내려받은 파일·폴더(하위 항목 포함)의 이름을 합친 형태로 바꾼다. 바꾼 개수를 돌려준다.
pub fn normalize_names(path: &Path) -> usize {
    let mut renamed = 0;
    if path.is_dir() {
        if let Ok(entries) = fs::read_dir(path) {
            for entry in entries.flatten() {
                renamed += normalize_names(&entry.path());
            }
        }
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return renamed;
    };
    let fixed = nfc(name);
    if fixed == name {
        return renamed;
    }
    let mut target = path.with_file_name(&fixed);
    // 같은 이름의 폴더가 이미 있으면 합치지 않고 다른 이름을 쓴다.
    // (파일은 scp가 그렇듯 같은 이름을 덮어쓴다.)
    if path.is_dir() && target.is_dir() && fs::canonicalize(&target).ok() != fs::canonicalize(path).ok() {
        target = unused_sibling(&target);
    }
    if fs::rename(path, &target).is_ok() {
        renamed += 1;
    }
    renamed
}

/// 원격 경로의 마지막 이름(내려받았을 때 로컬에 생기는 이름).
pub fn remote_basename(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or("")
}

/// 접속 대상.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Remote {
    pub host: String,
    /// SSH 포트(기본 22).
    pub port: u16,
    /// Mac 계정의 짧은 이름.
    pub user: String,
}

/// `ssh -V` 출력에서 주 버전을 읽는다. 예: "OpenSSH_for_Windows_9.5p1, LibreSSL 3.8.2" → 9.
pub fn openssh_major(version_output: &str) -> Option<u32> {
    let token = version_output.split([',', ' ']).next()?;
    let number = token.rsplit('_').next()?;
    let digits: String = number.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

/// 9.0 미만의 scp는 원격 경로를 원격 셸이 해석하므로 따옴표로 감싸야 한다.
/// 9.0부터는 SFTP 방식이라 경로를 그대로 넘긴다(따옴표를 붙이면 이름의 일부가 된다).
pub fn needs_shell_quoting(major: Option<u32>) -> bool {
    major.map_or(false, |m| m < 9)
}

fn shell_quote(path: &str) -> String {
    format!("'{}'", path.replace('\'', "'\\''"))
}

fn remote_spec(remote: &Remote, path: &str, quote: bool) -> String {
    let path = if quote { shell_quote(path) } else { path.to_string() };
    if remote.host.contains(':') {
        format!("[{}]:{}", remote.host, path)
    } else {
        format!("{}:{}", remote.host, path)
    }
}

/// `keep_dates`: 원본의 수정한 날짜를 그대로 둘지(`-p`).
fn common_args(remote: &Remote, keep_dates: bool) -> Vec<String> {
    let mut a: Vec<String> = [
        "-r",
        // 처음 보는 Mac의 키는 사용자에게 확인받고, 전에 본 것과 다르면 거부한다.
        "-o",
        "StrictHostKeyChecking=ask",
        "-o",
        "PreferredAuthentications=publickey,password,keyboard-interactive",
        "-o",
        "NumberOfPasswordPrompts=1",
        "-o",
        "ConnectTimeout=10",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    if keep_dates {
        a.push("-p".into());
    }
    a.push("-P".into());
    a.push(remote.port.to_string());
    if !remote.user.is_empty() {
        a.push("-o".into());
        a.push(format!("User={}", remote.user));
    }
    a
}

/// Mac에서 명령 하나를 실행하는 ssh 인자. (ssh는 포트 옵션이 소문자 `-p`다.)
pub fn ssh_args(remote: &Remote, command: &str) -> Vec<String> {
    let mut a = vec!["-T".to_string()];
    push_ssh_options(&mut a, remote);
    a.push("--".into());
    a.push(remote.host.clone());
    a.push(command.to_string());
    a
}

/// Mac 안의 화면 공유 포트에 표준 입출력을 잇는 ssh 인자.
/// 45초 동안 응답이 없으면 ssh가 연결을 끊는다.
pub fn tunnel_args(remote: &Remote, screen_port: u16) -> Vec<String> {
    let mut a: Vec<String> = ["-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=3", "-W"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    a.push(format!("127.0.0.1:{screen_port}"));
    push_ssh_options(&mut a, remote);
    a.push("--".into());
    a.push(remote.host.clone());
    a
}

fn push_ssh_options(a: &mut Vec<String>, remote: &Remote) {
    for option in [
        "StrictHostKeyChecking=ask",
        "PreferredAuthentications=publickey,password,keyboard-interactive",
        "NumberOfPasswordPrompts=1",
        "ConnectTimeout=10",
    ] {
        a.push("-o".into());
        a.push(option.into());
    }
    a.push("-p".into());
    a.push(remote.port.to_string());
    if !remote.user.is_empty() {
        a.push("-o".into());
        a.push(format!("User={}", remote.user));
    }
}

/// 암호화 연결에 실패했을 때의 안내.
pub fn explain_tunnel_error(stderr: &str) -> String {
    let s = stderr.to_lowercase();
    // Mac까지는 닿았지만 화면 공유 포트로 이어지지 않은 경우를 먼저 가린다.
    if s.contains("administratively prohibited") {
        return "Mac의 SSH 설정이 연결 전달을 막고 있습니다(AllowTcpForwarding).".into();
    }
    if s.contains("open failed") || s.contains("stdio forwarding failed") {
        return "Mac에 로그인했지만 화면 공유가 꺼져 있습니다. Mac의 시스템 설정 → 일반 → 공유에서 \"화면 공유\"를 켜세요.".into();
    }
    explain_error(stderr).replace("전송하지 못했습니다.", "암호화 연결을 만들지 못했습니다.")
}

/// 처음 보는 Mac인지 묻는 질문인지.
pub fn is_host_key_prompt(prompt: &str) -> bool {
    let p = prompt.to_lowercase();
    p.contains("yes/no") && !p.contains("password")
}

/// 질문에서 키 지문(`SHA256:…`)을 꺼낸다.
pub fn host_key_fingerprint(prompt: &str) -> Option<&str> {
    let rest = &prompt[prompt.find("SHA256:")?..];
    let end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || "+/=:".contains(c)))
        .unwrap_or(rest.len());
    (end > "SHA256:".len()).then(|| &rest[..end])
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn b64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = (chunk[0] as u32) << 16
            | (*chunk.get(1).unwrap_or(&0) as u32) << 8
            | *chunk.get(2).unwrap_or(&0) as u32;
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { B64[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { B64[n as usize & 63] as char } else { '=' });
    }
    out
}

/// 공백과 줄바꿈은 무시한다. 형식이 틀리면 `None`.
pub fn b64_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in text.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b' ' | b'\r' | b'\n' | b'\t' => continue,
            _ => return None,
        };
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// Mac에서 돌리는 클립보드 중계 스크립트(한 줄, zsh·bash 공용).
///
/// - 시작하면 `R`을 한 줄 낸다.
/// - Mac 클립보드의 글자가 바뀔 때마다 `C <base64>`를 한 줄 낸다(0.7초마다 확인, 1MB까지).
/// - 표준 입력으로 base64 한 줄을 받으면 그 글자를 Mac 클립보드에 넣는다.
/// - 표준 입력이 닫히면(연결이 끊기면) 끝나고, 확인 반복도 부모가 사라지면 스스로 끝난다.
pub const CLIPBOARD_BRIDGE_COMMAND: &str = "export LC_CTYPE=UTF-8; last=$(pbpaste | head -c 1048576 | base64 | tr -d '\\n'); echo R; ( while kill -0 $$ 2>/dev/null; do cur=$(pbpaste | head -c 1048576 | base64 | tr -d '\\n'); if [ \"$cur\" != \"$last\" ]; then last=$cur; printf 'C %s\\n' \"$cur\"; fi; sleep 0.7; done ) & while IFS= read -r line; do printf %s \"$line\" | base64 -D | pbcopy; done";

/// 중계 스크립트가 내는 한 줄.
#[derive(Debug, PartialEq, Eq)]
pub enum BridgeLine {
    Ready,
    /// Mac 클립보드의 새 글자(자모가 풀린 한글은 합친 형태로 바꿈).
    Clipboard(String),
}

pub fn parse_bridge_line(line: &str) -> Option<BridgeLine> {
    let line = line.trim_end_matches(['\r', '\n']);
    if line == "R" {
        return Some(BridgeLine::Ready);
    }
    let payload = line.strip_prefix("C ")?;
    let bytes = b64_decode(payload)?;
    let text = nfc(&String::from_utf8_lossy(&bytes));
    (!text.is_empty()).then_some(BridgeLine::Clipboard(text))
}

/// Mac 클립보드의 글자를 UTF-8로 내놓는 명령. 한글 경로가 깨지지 않게 문자 집합을 지정한다.
pub const READ_CLIPBOARD_COMMAND: &str = "env LC_CTYPE=UTF-8 pbpaste";

/// 로컬 파일·폴더를 Mac의 `dir`(홈 기준 상대 경로 또는 절대 경로)로 올리는 scp 인자.
pub fn upload_args(remote: &Remote, files: &[String], dir: &str, quote: bool) -> Vec<String> {
    // 보낼 때는 원본의 수정한 날짜를 유지한다.
    let mut a = common_args(remote, true);
    a.push("--".into());
    a.extend(files.iter().cloned());
    let dir = dir.trim().trim_end_matches('/');
    let target = if dir.is_empty() { ".".to_string() } else { dir.to_string() };
    a.push(remote_spec(remote, &format!("{target}/"), quote));
    a
}

/// Mac의 절대 경로들을 로컬 폴더 `dest`로 내려받는 scp 인자.
///
/// `keep_dates`가 꺼져 있으면 받은 파일의 수정한 날짜가 받은 시각이 된다. Windows의
/// 다운로드 폴더는 보통 날짜순으로 보므로, 그래야 방금 받은 파일이 맨 위에 보인다.
pub fn download_args(
    remote: &Remote,
    paths: &[String],
    dest: &str,
    quote: bool,
    keep_dates: bool,
) -> Vec<String> {
    let mut a = common_args(remote, keep_dates);
    a.push("--".into());
    a.extend(paths.iter().map(|p| remote_spec(remote, p, quote)));
    a.push(dest.to_string());
    a
}

/// Mac 클립보드로 받은 "경로 이름 복사" 결과에서 절대 경로만 골라낸다.
pub fn parse_remote_paths(clipboard: &str) -> Vec<String> {
    clipboard
        .lines()
        .map(|l| l.trim_matches(|c: char| c == '\r' || c == '\0' || c == ' '))
        .filter(|l| l.starts_with('/') && l.len() > 1 && !l.contains('\0'))
        .map(|l| l.to_string())
        .collect()
}

/// scp가 암호를 물을 때의 응답. 암호를 묻는 질문에만 답하고, 호스트 키 확인
/// 같은 다른 질문에는 답하지 않는다.
pub fn askpass_reply(prompt: &str, secret: &str) -> Option<String> {
    let p = prompt.to_lowercase();
    if p.contains("yes/no") || p.contains("fingerprint") || p.contains("passphrase") {
        return None;
    }
    p.contains("password").then(|| secret.to_string())
}

/// scp 오류 출력을 사용자가 조치할 수 있는 안내로 바꾼다.
pub fn explain_error(stderr: &str) -> String {
    let s = stderr.to_lowercase();
    let hint = if s.contains("connection refused") {
        "Mac에서 원격 로그인이 꺼져 있습니다. Mac의 시스템 설정 → 일반 → 공유에서 \"원격 로그인\"을 켜세요."
    } else if s.contains("timed out") || s.contains("no route") || s.contains("unreachable") {
        "Mac에 닿지 않습니다. 네트워크와 주소를 확인하세요."
    } else if s.contains("identification has changed") {
        "이 주소의 Mac이 전에 접속한 것과 다릅니다. 같은 Mac이 맞다면 Windows의 사용자 폴더\\.ssh\\known_hosts 파일에서 이 주소의 줄을 지우고 다시 시도하세요."
    } else if s.contains("host key verification failed") {
        "이 Mac의 지문을 확인하지 않아 연결을 중단했습니다."
    } else if s.contains("permission denied") || s.contains("authentication") {
        "로그인이 거부됐습니다. 사용자 이름은 Mac 계정의 짧은 이름(홈 폴더 이름)이어야 합니다. 화면 공유 자체는 전체 이름도 받지만 SSH(암호화 연결·파일 전송)에는 짧은 이름이 필요합니다."
    } else if s.contains("no such file") || s.contains("not a directory") {
        "경로를 찾을 수 없습니다. 파일이 옮겨졌거나 받을 폴더가 없습니다."
    } else if s.contains("no space") || s.contains("disk quota") {
        "저장 공간이 부족합니다."
    } else {
        "전송하지 못했습니다."
    };
    let detail: Vec<&str> = stderr
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.to_lowercase().starts_with("warning: permanently added"))
        .collect();
    if detail.is_empty() {
        hint.to_string()
    } else {
        let tail = detail[detail.len().saturating_sub(3)..].join("\n");
        format!("{hint}\n\n{tail}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mac() -> Remote {
        Remote { host: "192.168.0.5".into(), port: 22, user: "kim".into() }
    }

    #[test]
    fn version_parsing() {
        assert_eq!(openssh_major("OpenSSH_for_Windows_9.5p1, LibreSSL 3.8.2"), Some(9));
        assert_eq!(openssh_major("OpenSSH_for_Windows_8.1p1, LibreSSL 3.0.2"), Some(8));
        assert_eq!(openssh_major("OpenSSH_10.0p2, OpenSSL 3.5"), Some(10));
        assert_eq!(openssh_major("garbage"), None);
        assert!(needs_shell_quoting(Some(8)));
        assert!(!needs_shell_quoting(Some(9)));
        assert!(!needs_shell_quoting(None));
    }

    #[test]
    fn upload_arguments() {
        let files = vec!["C:\\Users\\me\\보고서 (1).pdf".to_string(), "D:\\사진".to_string()];
        let a = upload_args(&mac(), &files, "Downloads", false);
        assert_eq!(a.last().unwrap(), "192.168.0.5:Downloads/");
        assert!(a.contains(&"-p".to_string()));
        let sep = a.iter().position(|x| x == "--").unwrap();
        assert_eq!(&a[sep + 1..sep + 3], &files[..]);
        assert!(a.windows(2).any(|w| w[0] == "-o" && w[1] == "User=kim"));
        assert!(a.windows(2).any(|w| w[0] == "-P" && w[1] == "22"));
        assert!(a.contains(&"StrictHostKeyChecking=ask".to_string()));
        // 공백이 있는 폴더: 구버전은 따옴표, 신버전은 그대로.
        let old = upload_args(&mac(), &files, "/Volumes/My Disk/in/", true);
        assert_eq!(old.last().unwrap(), "192.168.0.5:'/Volumes/My Disk/in/'");
        let new = upload_args(&mac(), &files, "/Volumes/My Disk/in/", false);
        assert_eq!(new.last().unwrap(), "192.168.0.5:/Volumes/My Disk/in/");
        assert_eq!(upload_args(&mac(), &files, "", false).last().unwrap(), "192.168.0.5:./");
    }

    #[test]
    fn hangul_names_are_composed() {
        // macOS가 주는 풀린 형태: ㄲㅓㄲㅡㄹㅁㅔㅇㅣㅋㅓ
        let decomposed = "\u{1101}\u{1165}\u{1101}\u{1173}\u{11af}\u{1106}\u{1166}\u{110b}\u{1175}\u{110f}\u{1165}-20261116-1842";
        assert_eq!(nfc(decomposed), "꺼끌메이커-20261116-1842");
        assert_eq!(nfc("already 합쳐짐.txt"), "already 합쳐짐.txt");
        assert_eq!(remote_basename("/Users/kim/사진/"), "사진");
        assert_eq!(remote_basename("/Users/kim/a b.txt"), "a b.txt");
    }

    #[test]
    fn downloaded_names_are_renamed() {
        let root = std::env::temp_dir().join(format!("sswin-nfc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let folder = "\u{1109}\u{1161}\u{110c}\u{1175}\u{11ab}"; // 사진 (풀린 형태)
        let file = "\u{1112}\u{1161}\u{11ab}.txt"; // 한.txt (풀린 형태)
        fs::create_dir_all(root.join(folder)).unwrap();
        fs::write(root.join(folder).join(file), b"x").unwrap();
        fs::write(root.join("plain.txt"), b"y").unwrap();
        // 폴더와 그 안의 파일, 두 개의 이름이 바뀐다.
        assert_eq!(normalize_names(&root.join(folder)), 2);
        assert_eq!(normalize_names(&root.join("plain.txt")), 0);
        let names = |dir: &Path| -> Vec<String> {
            let mut v: Vec<String> = fs::read_dir(dir)
                .unwrap()
                .flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .collect();
            v.sort();
            v
        };
        // 이름을 구분하지 않는 파일 시스템(macOS)에서는 저장된 형태가 그대로일 수 있으므로
        // 합친 형태로 읽었을 때 같은지만 본다. 내용은 유지되어야 한다.
        let top: Vec<String> = names(&root).iter().map(|n| nfc(n)).collect();
        assert_eq!(top, vec!["plain.txt".to_string(), "사진".to_string()]);
        let inner: Vec<String> = names(&root.join("사진")).iter().map(|n| nfc(n)).collect();
        assert_eq!(inner, vec!["한.txt".to_string()]);
        assert_eq!(fs::read(root.join("사진").join("한.txt")).unwrap(), b"x");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn base64_round_trip() {
        assert_eq!(b64_encode(b""), "");
        assert_eq!(b64_encode(b"f"), "Zg==");
        assert_eq!(b64_encode(b"fo"), "Zm8=");
        assert_eq!(b64_encode(b"foobar"), "Zm9vYmFy");
        for text in ["", "a", "한글 ✓ 붙여넣기\n둘째 줄", "\u{1F600}"] {
            assert_eq!(b64_decode(&b64_encode(text.as_bytes())).unwrap(), text.as_bytes());
        }
        assert_eq!(b64_decode("Zm9v\nYmFy\n").unwrap(), b"foobar");
        assert!(b64_decode("Zm9v*").is_none());
    }

    #[test]
    fn bridge_lines() {
        assert_eq!(parse_bridge_line("R\n"), Some(BridgeLine::Ready));
        let line = format!("C {}", b64_encode("복사한 글".as_bytes()));
        assert_eq!(parse_bridge_line(&line), Some(BridgeLine::Clipboard("복사한 글".into())));
        // Mac이 자모를 풀어서 준 글은 합쳐서 돌려준다.
        let nfd = format!("C {}", b64_encode("\u{1112}\u{1161}\u{11ab}".as_bytes()));
        assert_eq!(parse_bridge_line(&nfd), Some(BridgeLine::Clipboard("한".into())));
        // 빈 클립보드(그림만 복사한 경우 등)와 알 수 없는 줄은 무시한다.
        assert_eq!(parse_bridge_line("C "), None);
        assert_eq!(parse_bridge_line("Last login: today"), None);
        // 스크립트는 한 줄이어야 하고 작은따옴표 줄바꿈 표기가 살아 있어야 한다.
        assert!(!CLIPBOARD_BRIDGE_COMMAND.contains('\n'));
        assert!(CLIPBOARD_BRIDGE_COMMAND.contains("tr -d '\\n'"));
        assert!(CLIPBOARD_BRIDGE_COMMAND.contains("printf 'C %s\\n' \"$cur\""));
    }

    #[test]
    fn tunnel_arguments_and_errors() {
        let a = tunnel_args(&mac(), 5901);
        assert!(a.windows(2).any(|w| w[0] == "-W" && w[1] == "127.0.0.1:5901"));
        assert!(a.contains(&"StrictHostKeyChecking=ask".to_string()));
        assert_eq!(&a[a.len() - 2..], &["--".to_string(), "192.168.0.5".to_string()]);
        let off = "channel 0: open failed: connect failed: Connection refused\nstdio forwarding failed";
        assert!(explain_tunnel_error(off).contains("화면 공유가 꺼져"));
        assert!(explain_tunnel_error("connect to host x port 22: Connection refused").contains("원격 로그인"));
        assert!(explain_tunnel_error("open failed: administratively prohibited").contains("AllowTcpForwarding"));
        assert!(explain_tunnel_error("").contains("암호화 연결"));
    }

    #[test]
    fn host_key_prompts() {
        let p = "The authenticity of host 'x' can't be established.\nED25519 key fingerprint is SHA256:Ab+/9.\nAre you sure you want to continue connecting (yes/no/[fingerprint])? ";
        assert!(is_host_key_prompt(p));
        assert_eq!(host_key_fingerprint(p), Some("SHA256:Ab+/9"));
        assert!(!is_host_key_prompt("kim@x's password: "));
        assert_eq!(host_key_fingerprint("SHA256:"), None);
    }

    #[test]
    fn ssh_arguments() {
        let a = ssh_args(&mac(), READ_CLIPBOARD_COMMAND);
        assert_eq!(&a[a.len() - 2..], &["192.168.0.5".to_string(), "env LC_CTYPE=UTF-8 pbpaste".to_string()]);
        assert!(a.windows(2).any(|w| w[0] == "-p" && w[1] == "22"));
        assert!(!a.contains(&"-P".to_string()));
        assert!(a.windows(2).any(|w| w[0] == "-o" && w[1] == "User=kim"));
    }

    #[test]
    fn download_arguments() {
        let paths = vec!["/Users/kim/Desktop/a b.txt".to_string(), "/tmp/it's".to_string()];
        let new = download_args(&mac(), &paths, "C:\\Users\\me\\Downloads", false, false);
        assert_eq!(new[new.len() - 3], "192.168.0.5:/Users/kim/Desktop/a b.txt");
        assert_eq!(new.last().unwrap(), "C:\\Users\\me\\Downloads");
        // 받은 파일은 기본적으로 받은 시각을 갖고, 설정하면 원본 날짜를 유지한다.
        assert!(!new.contains(&"-p".to_string()));
        let old = download_args(&mac(), &paths, "C:\\d", true, true);
        assert_eq!(old[old.len() - 3], "192.168.0.5:'/Users/kim/Desktop/a b.txt'");
        assert!(old.contains(&"-p".to_string()));
        assert_eq!(old[old.len() - 2], "192.168.0.5:'/tmp/it'\\''s'");
        let v6 = Remote { host: "fe80::1".into(), port: 2222, user: String::new() };
        let a = download_args(&v6, &paths[..1], "C:\\d", false, false);
        assert_eq!(a[a.len() - 2], "[fe80::1]:/Users/kim/Desktop/a b.txt");
        assert!(!a.iter().any(|x| x.starts_with("User=")));
        assert!(a.windows(2).any(|w| w[0] == "-P" && w[1] == "2222"));
    }

    #[test]
    fn remote_paths_from_clipboard() {
        assert_eq!(
            parse_remote_paths("/Users/kim/a.txt\r\n/Users/kim/폴더/b c.png\n"),
            vec!["/Users/kim/a.txt", "/Users/kim/폴더/b c.png"]
        );
        assert!(parse_remote_paths("그냥 복사한 글\nhello").is_empty());
        assert!(parse_remote_paths("/").is_empty());
        assert_eq!(parse_remote_paths("메모\n/tmp/x\0"), vec!["/tmp/x"]);
    }

    #[test]
    fn askpass_only_answers_password_prompts() {
        assert_eq!(askpass_reply("kim@192.168.0.5's password: ", "pw"), Some("pw".into()));
        assert_eq!(askpass_reply("(kim@mac) Password:", "pw"), Some("pw".into()));
        assert_eq!(
            askpass_reply("Are you sure you want to continue connecting (yes/no/[fingerprint])?", "pw"),
            None
        );
        assert_eq!(askpass_reply("Enter passphrase for key 'C:/id_rsa': ", "pw"), None);
        assert_eq!(askpass_reply("", "pw"), None);
    }

    #[test]
    fn error_hints() {
        assert!(explain_error("ssh: connect to host x port 22: Connection refused").contains("원격 로그인"));
        assert!(explain_error("kim@x: Permission denied (publickey,password).").contains("짧은 이름"));
        assert!(explain_error("REMOTE HOST IDENTIFICATION HAS CHANGED!\nHost key verification failed.").contains("known_hosts"));
        assert!(explain_error("Host key verification failed.").contains("지문"));
        let e = explain_error("Warning: Permanently added 'x' to the list of known hosts.\nscp: /a: No such file or directory\n");
        assert!(e.contains("경로를 찾을 수 없습니다") && e.contains("No such file") && !e.contains("Permanently"));
        assert_eq!(explain_error(""), "전송하지 못했습니다.");
    }
}
