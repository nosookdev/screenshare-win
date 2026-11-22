//! SSH로 Mac과 글자 클립보드를 주고받는 연결.
//!
//! macOS의 화면 공유 서버는 Apple 클라이언트가 아니면 클립보드를 주고받지
//! 않는다. 그래서 파일 전송에 쓰는 것과 같은 SSH 연결 하나를 열어 두고,
//! Mac에서 작은 셸 스크립트를 돌려 클립보드를 중계한다. Mac에 설치할 것은 없다.

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;
use std::thread;

use screenshare_core::transfer::{
    b64_encode, explain_error, parse_bridge_line, ssh_args, BridgeLine, Remote,
    CLIPBOARD_BRIDGE_COMMAND,
};

use super::files;

pub struct ClipBridge {
    child: Child,
    tx: Sender<String>,
    stopping: Arc<AtomicBool>,
}

impl ClipBridge {
    /// 연결을 시작한다.
    ///
    /// `on_text`: Mac 클립보드의 글자가 바뀔 때마다 다른 스레드에서 불린다.
    /// `on_down`: 연결이 스스로 끊겼을 때(로그인 실패 등) 이유와 함께 한 번 불린다.
    pub fn start(
        remote: &Remote,
        password: &str,
        on_text: Box<dyn Fn(String) + Send>,
        on_down: Box<dyn FnOnce(String) + Send>,
    ) -> Result<ClipBridge, String> {
        let mut command = files::prepared("ssh.exe", password)?;
        let mut child = command
            .args(ssh_args(remote, CLIPBOARD_BRIDGE_COMMAND))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("ssh를 실행하지 못했습니다: {e}"))?;
        files::log("클립보드 연결 시작(ssh)");

        let mut stdin = child.stdin.take().ok_or("ssh 입력을 열 수 없습니다")?;
        let stdout = child.stdout.take().ok_or("ssh 출력을 열 수 없습니다")?;
        let mut stderr = child.stderr.take().ok_or("ssh 오류 출력을 열 수 없습니다")?;
        let stopping = Arc::new(AtomicBool::new(false));

        // 보내는 쪽: 화면 스레드가 막히지 않도록 따로 쓴다.
        let (tx, rx) = channel::<String>();
        thread::spawn(move || {
            for text in rx {
                let line = format!("{}\n", b64_encode(text.as_bytes()));
                if stdin.write_all(line.as_bytes()).and_then(|_| stdin.flush()).is_err() {
                    break;
                }
            }
        });

        // 오류 출력은 끊겼을 때 이유를 알리는 데 쓴다.
        let errors = thread::spawn(move || {
            let mut text = String::new();
            let _ = stderr.read_to_string(&mut text);
            text
        });

        let stop_flag = stopping.clone();
        thread::spawn(move || {
            let mut ready = false;
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                match parse_bridge_line(&line) {
                    Some(BridgeLine::Ready) => {
                        ready = true;
                        files::log("클립보드 연결 준비됨");
                    }
                    Some(BridgeLine::Clipboard(text)) => on_text(text),
                    None => {}
                }
            }
            let stderr_text = errors.join().unwrap_or_default();
            files::log(&format!(
                "클립보드 연결 종료 | 준비됨 {ready} | 오류 출력: {}",
                stderr_text.trim().replace('\n', " / ")
            ));
            if !stop_flag.load(Ordering::Relaxed) {
                on_down(explain_error(&stderr_text));
            }
        });

        Ok(ClipBridge { child, tx, stopping })
    }

    /// 글자를 Mac 클립보드에 넣는다.
    pub fn send(&self, text: &str) {
        if !text.is_empty() {
            let _ = self.tx.send(text.to_string());
        }
    }
}

impl Drop for ClipBridge {
    fn drop(&mut self) {
        // 입력이 닫히면 Mac 쪽 스크립트도 스스로 끝난다.
        self.stopping.store(true, Ordering::Relaxed);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
