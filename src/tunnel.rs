//! 화면 통신을 SSH로 감싸는 연결.
//!
//! `ssh -W`는 표준 입출력을 Mac 안의 화면 공유 포트에 이어 준다. 프로토콜 코어는
//! `TcpStream`을 쓰므로, 이 프로세스 안에서만 쓰는 로컬 소켓 한 쌍을 만들어 중계한다.
//! 소켓은 우리 쪽 연결 하나만 받고 곧바로 닫으므로 다른 프로그램이 끼어들 수 없다.

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

pub struct Tunnel {
    /// 화면 공유 서버로 이어지는 소켓. 끊으면(shutdown) ssh도 끝난다.
    pub stream: TcpStream,
    errors: Receiver<String>,
}

fn socket_pair() -> io::Result<(TcpStream, TcpStream)> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let ours = TcpStream::connect(listener.local_addr()?)?;
    let expected = ours.local_addr()?;
    loop {
        let (theirs, peer) = listener.accept()?;
        // 그 사이 다른 프로그램이 먼저 붙었다면 버린다.
        if peer == expected {
            ours.set_nodelay(true)?;
            theirs.set_nodelay(true)?;
            return Ok((ours, theirs));
        }
    }
}

fn pump(mut from: impl Read, mut to: impl Write) {
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match from.read(&mut buf) {
            Ok(0) => return,
            Ok(n) => {
                if to.write_all(&buf[..n]).and_then(|_| to.flush()).is_err() {
                    return;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return,
        }
    }
}

fn kill(child: &Mutex<Child>) {
    let mut c = child.lock().unwrap_or_else(|e| e.into_inner());
    let _ = c.kill();
    let _ = c.wait();
}

/// `command`(ssh와 인자)를 실행해 그 표준 입출력에 이어진 소켓을 만든다.
pub fn open(mut command: Command) -> io::Result<Tunnel> {
    let (ours, theirs) = socket_pair()?;
    let to_child = theirs.try_clone()?;
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdin = child.stdin.take().expect("piped");
    let stdout = child.stdout.take().expect("piped");
    let mut stderr = child.stderr.take().expect("piped");
    let child = Arc::new(Mutex::new(child));

    let (tx, errors) = channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stderr.read_to_end(&mut bytes);
        let _ = tx.send(String::from_utf8_lossy(&bytes).into_owned());
    });
    let c = child.clone();
    thread::spawn(move || {
        pump(to_child, stdin);
        kill(&c);
    });
    thread::spawn(move || {
        pump(stdout, &theirs);
        let _ = theirs.shutdown(Shutdown::Both);
        kill(&child);
    });
    Ok(Tunnel { stream: ours, errors })
}

impl Tunnel {
    /// ssh가 스스로 끝났을 때 남긴 오류 출력. 아직 살아 있으면 `None`.
    pub fn failure(&self) -> Option<String> {
        self.errors.recv_timeout(Duration::from_secs(2)).ok()
    }
}
