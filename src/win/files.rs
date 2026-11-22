//! 파일 전송 실행: Windows에 포함된 OpenSSH `scp.exe`를 숨은 프로세스로 돌린다.

use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;

use screenshare_core::transfer::{
    download_args, explain_error, needs_shell_quoting, normalize_names, openssh_major,
    parse_remote_paths, remote_basename, ssh_args, upload_args, Remote, READ_CLIPBOARD_COMMAND,
};

use super::{from_wide, wide};

/// scp가 암호를 물을 때 이 프로그램을 다시 실행해 답하게 한다. 그때 암호를 넘기는 환경 변수.
pub const SECRET_ENV: &str = "SCREENSHARE_ASKPASS_SECRET";

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub enum Job {
    /// 로컬 경로들을 Mac으로.
    Upload(Vec<String>),
    /// Mac의 절대 경로들을 Windows의 다운로드 폴더로.
    Download(Vec<String>),
    /// Mac 클립보드에 복사된 경로를 SSH로 읽어 와 내려받는다.
    /// (화면 공유 서버가 클립보드를 보내오지 않을 때의 대비책)
    DownloadFromClipboard,
}

pub struct Request {
    pub remote: Remote,
    pub password: String,
    pub job: Job,
    /// 올릴 때 받을 Mac 폴더(홈 기준 상대 경로 또는 절대 경로).
    pub upload_dir: String,
}

/// scp.exe와 ssh.exe가 있는 폴더.
fn openssh_dir() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(root) = std::env::var_os("SystemRoot") {
        candidates.push(PathBuf::from(root).join("System32").join("OpenSSH"));
    }
    if let Some(path) = std::env::var_os("PATH") {
        candidates.extend(std::env::split_paths(&path));
    }
    candidates.into_iter().find(|d| d.join("scp.exe").is_file())
}

/// Windows의 다운로드 폴더.
pub fn downloads_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Downloads")
}

/// 공백이 든 경로는 짧은 이름(8.3)으로 바꾼다. OpenSSH가 암호 도우미 경로를
/// 따옴표 없이 실행하는 경우에 대비한 것이다.
fn spaceless(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy().to_string();
    if !text.contains(' ') {
        return path;
    }
    let long = wide(&text);
    let mut short = [0u16; 1024];
    let n = unsafe { GetShortPathNameW(long.as_ptr(), short.as_mut_ptr(), short.len() as u32) };
    if n > 0 && (n as usize) < short.len() {
        PathBuf::from(from_wide(&short))
    } else {
        path
    }
}

/// 전송을 실행하고 끝날 때까지 기다린다. 성공하면 요약 문구, 실패하면 안내 문구.
pub fn run(req: &Request) -> Result<String, String> {
    let dir = openssh_dir().ok_or_else(|| {
        "Windows에 OpenSSH 클라이언트가 없습니다.\nWindows 설정 → 시스템 → 선택적 기능에서 \"OpenSSH 클라이언트\"를 추가한 뒤 다시 시도하세요.".to_string()
    })?;
    let version = Command::new(dir.join("ssh.exe"))
        .arg("-V")
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()
        .map(|o| format!("{}{}", String::from_utf8_lossy(&o.stderr), String::from_utf8_lossy(&o.stdout)));
    let quote = needs_shell_quoting(version.as_deref().and_then(openssh_major));

    let helper = std::env::current_exe()
        .map(spaceless)
        .map_err(|e| format!("실행 파일 위치를 알 수 없습니다: {e}"))?;
    // 암호는 화면에 묻지 않고 이 프로그램이 대신 답한다.
    let spawn = |tool: &str, args: &[String], capture_stdout: bool| {
        Command::new(dir.join(tool))
            .args(args)
            .env("SSH_ASKPASS", &helper)
            .env("SSH_ASKPASS_REQUIRE", "force")
            .env("DISPLAY", "screenshare:0")
            .env(SECRET_ENV, &req.password)
            .stdin(Stdio::null())
            .stdout(if capture_stdout { Stdio::piped() } else { Stdio::null() })
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("{tool}를 실행하지 못했습니다: {e}"))
    };

    let from_clipboard;
    let job = match &req.job {
        Job::DownloadFromClipboard => {
            let out = spawn("ssh.exe", &ssh_args(&req.remote, READ_CLIPBOARD_COMMAND), true)?;
            if !out.status.success() {
                return Err(explain_error(&String::from_utf8_lossy(&out.stderr)));
            }
            let paths = parse_remote_paths(&String::from_utf8_lossy(&out.stdout));
            if paths.is_empty() {
                return Err("Mac에서 선택한 항목의 경로를 받지 못했습니다.\nMac의 Finder에서 파일이나 폴더를 선택했는지 확인한 뒤 다시 시도하세요.".into());
            }
            from_clipboard = Job::Download(paths);
            &from_clipboard
        }
        other => other,
    };

    let (args, summary) = match job {
        Job::DownloadFromClipboard => unreachable!("위에서 Download로 바꿨다"),
        Job::Upload(files) => (
            upload_args(&req.remote, files, &req.upload_dir, quote),
            format!("{}개 항목을 Mac의 {} 폴더로 보냈습니다", files.len(), req.upload_dir),
        ),
        Job::Download(paths) => {
            let dest = downloads_dir();
            std::fs::create_dir_all(&dest).map_err(|e| format!("받을 폴더를 만들 수 없습니다: {e}"))?;
            let dest = dest.to_string_lossy().to_string();
            (
                download_args(&req.remote, paths, &dest, quote),
                format!("{}개 항목을 {}에 받았습니다", paths.len(), dest),
            )
        }
    };
    let output = spawn("scp.exe", &args, false)?;
    if output.status.success() {
        // Mac은 한글 이름을 자모를 풀어서 주므로, 받은 항목의 이름을 합친 형태로 바꾼다.
        if let Job::Download(paths) = job {
            let dest = downloads_dir();
            for p in paths {
                normalize_names(&dest.join(remote_basename(p)));
            }
        }
        Ok(summary)
    } else {
        Err(explain_error(&String::from_utf8_lossy(&output.stderr)))
    }
}
