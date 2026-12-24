//! 저장되는 설정과 연결 목록. 암호는 여기에 저장하지 않는다.

use std::fs;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::keymap::{MacModifiers, ModifierLayout};
use crate::rfb::{EncodingPreset, Quality, DEFAULT_PORT};
use crate::transfer::Remote;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Settings {
    /// "full" | "medium" | "low"
    pub quality: String,
    /// "auto" | "compatible"
    pub encodings: String,
    /// "alt_command" | "win_command"
    pub modifier_layout: String,
    /// Windows 키·Alt+Tab 등을 가로채 원격으로 보낸다.
    pub grab_system_keys: bool,
    /// 한글을 Windows 입력기로 조합해 완성된 글자를 보낸다.
    /// macOS 화면 공유 서버는 받은 글자 키를 Mac 입력기에 넘기지 않고 그대로
    /// 입력하므로, Mac 쪽 입력 소스를 한글로 바꿔도 영문만 들어간다.
    pub local_ime: bool,
    /// `local_ime`가 꺼져 있을 때 한/영 키를 Control+Space로 보낸다(고급).
    pub hangul_switches_input: bool,
    /// 원격 화면을 창 크기에 맞춘다.
    pub fit_to_window: bool,
    pub clipboard_sync: bool,
    /// 관찰 모드로 시작한다.
    pub view_only: bool,
    /// 휠 한 칸에 보낼 스크롤 횟수(1~50). Mac은 한 번에 조금씩만 움직이므로 여러 번 보낸다.
    pub wheel_speed: u32,
    /// 파일을 보낼 때 받을 Mac 폴더. 홈 폴더 기준 상대 경로 또는 절대 경로(고급).
    pub upload_folder: String,
    /// Mac에서 받은 파일에 원본의 수정한 날짜를 유지한다. 끄면 받은 시각이 된다(고급).
    pub download_keep_dates: bool,
    /// 화면 통신을 SSH로 암호화한다. 실패해도 암호화 없이 다시 연결하지 않는다.
    pub use_ssh_tunnel: bool,
    /// 암호화 연결·클립보드·파일 전송에 쓰는 SSH 포트(고급).
    pub ssh_port: u16,
    /// SSH에 쓸 Mac 계정의 짧은 이름. 비우면 화면 공유 로그인 이름을 쓴다(고급).
    pub ssh_user: String,
    /// 원격 커서 모양을 받아 로컬 커서로 표시한다(고급). 커서가 이상하면 끈다.
    pub remote_cursor: bool,
    /// 서버가 Command로 해석하는 키심(고급).
    pub keysym_command: u32,
    /// 서버가 Option으로 해석하는 키심(고급).
    pub keysym_option: u32,
}

impl Default for Settings {
    fn default() -> Self {
        let mac = MacModifiers::default();
        Settings {
            quality: "full".into(),
            encodings: "auto".into(),
            modifier_layout: "alt_command".into(),
            grab_system_keys: true,
            local_ime: true,
            hangul_switches_input: true,
            fit_to_window: true,
            clipboard_sync: true,
            view_only: false,
            wheel_speed: 5,
            upload_folder: "Downloads".into(),
            download_keep_dates: false,
            use_ssh_tunnel: true,
            ssh_port: 22,
            ssh_user: String::new(),
            remote_cursor: true,
            keysym_command: mac.command,
            keysym_option: mac.option,
        }
    }
}

impl Settings {
    /// SSH 접속 대상. 따로 정한 계정 이름이 없으면 화면 공유 로그인 이름을 쓴다.
    pub fn ssh_remote(&self, host: &str, username: &str) -> Remote {
        let user = self.ssh_user.trim();
        Remote {
            host: host.to_string(),
            port: self.ssh_port,
            user: if user.is_empty() { username } else { user }.to_string(),
        }
    }

    pub fn quality(&self) -> Quality {
        match self.quality.as_str() {
            "medium" => Quality::Medium,
            "low" => Quality::Low,
            _ => Quality::Full,
        }
    }

    pub fn set_quality(&mut self, q: Quality) {
        self.quality = match q {
            Quality::Full => "full",
            Quality::Medium => "medium",
            Quality::Low => "low",
        }
        .into();
    }

    pub fn encodings(&self) -> EncodingPreset {
        match self.encodings.as_str() {
            "compatible" => EncodingPreset::Compatible,
            _ => EncodingPreset::Auto,
        }
    }

    pub fn set_encodings(&mut self, e: EncodingPreset) {
        self.encodings = match e {
            EncodingPreset::Auto => "auto",
            EncodingPreset::Compatible => "compatible",
        }
        .into();
    }

    pub fn modifier_layout(&self) -> ModifierLayout {
        match self.modifier_layout.as_str() {
            "win_command" => ModifierLayout::WinIsCommand,
            _ => ModifierLayout::AltIsCommand,
        }
    }

    pub fn set_modifier_layout(&mut self, l: ModifierLayout) {
        self.modifier_layout = match l {
            ModifierLayout::AltIsCommand => "alt_command",
            ModifierLayout::WinIsCommand => "win_command",
        }
        .into();
    }

    /// 휠 한 칸(델타 120)에 보낼 스크롤 횟수.
    pub fn wheel_steps(&self) -> i32 {
        self.wheel_speed.clamp(1, 50) as i32
    }

    pub fn mac_modifiers(&self) -> MacModifiers {
        MacModifiers {
            command: self.keysym_command,
            option: self.keysym_option,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct SavedConnection {
    pub host: String,
    pub port: u16,
    pub username: String,
    /// 암호가 Windows 자격 증명 관리자에 저장되어 있는지.
    pub password_saved: bool,
    /// 마지막 접속 시각(유닉스 초).
    pub last_used: u64,
}

impl SavedConnection {
    /// 목록에 보여 줄 이름.
    pub fn label(&self) -> String {
        let target = format_target(&self.host, self.port);
        if self.username.is_empty() {
            target
        } else {
            format!("{}@{}", self.username, target)
        }
    }

    /// 자격 증명 관리자에서 쓰는 키.
    pub fn credential_key(&self) -> String {
        credential_key_for(&self.host, self.port)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Config {
    pub settings: Settings,
    pub connections: Vec<SavedConnection>,
}

impl Config {
    /// 파일이 없거나 읽을 수 없으면 기본값을 돌려준다.
    pub fn load(path: &Path) -> Config {
        fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, json)?;
        fs::rename(&tmp, path)
    }

    /// 접속한 대상을 목록 맨 앞으로 올린다(없으면 추가). 최대 30개를 유지한다.
    pub fn remember(&mut self, entry: SavedConnection) {
        self.connections.retain(|c| {
            !(c.host.eq_ignore_ascii_case(&entry.host) && c.port == entry.port)
        });
        self.connections.insert(0, entry);
        self.connections.truncate(30);
    }
}

/// 자격 증명 관리자에 저장할 때 붙이는 이름의 앞부분.
pub const CREDENTIAL_PREFIX: &str = "ScreenShareWin:";

/// 주소와 포트에 해당하는 자격 증명 이름.
pub fn credential_key_for(host: &str, port: u16) -> String {
    format!("{CREDENTIAL_PREFIX}{}:{}", host.to_lowercase(), port)
}

/// 자격 증명 이름에서 주소와 포트를 되찾는다. 이 프로그램이 만든 이름이 아니면 `None`.
pub fn parse_credential_key(key: &str) -> Option<(String, u16)> {
    let rest = key.strip_prefix(CREDENTIAL_PREFIX)?;
    // IPv6 주소에는 콜론이 들어 있으므로 마지막 콜론 뒤만 포트로 본다.
    let (host, port) = rest.rsplit_once(':')?;
    if host.is_empty() {
        return None;
    }
    Some((host.to_string(), port.parse().ok()?))
}

/// 사용자가 입력한 연결 대상.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
}

fn parse_port(s: &str) -> Option<u16> {
    let n: u32 = s.parse().ok()?;
    match n {
        // VNC 관례: 100 미만은 디스플레이 번호.
        0..=99 => Some(DEFAULT_PORT + n as u16),
        100..=65535 => Some(n as u16),
        _ => None,
    }
}

/// `호스트`, `호스트:포트`, `[IPv6]:포트`, `vnc://사용자@호스트:포트` 형식을 해석한다.
pub fn parse_target(input: &str) -> Option<Target> {
    let mut s = input.trim();
    if let Some(i) = s.find("://") {
        if !s[..i].eq_ignore_ascii_case("vnc") {
            return None;
        }
        s = &s[i + 3..];
    }
    let s = s.split(['/', '?']).next().unwrap_or("");
    let (username, rest) = match s.rfind('@') {
        Some(i) => {
            let user = s[..i].split(':').next().unwrap_or("");
            ((!user.is_empty()).then(|| user.to_string()), &s[i + 1..])
        }
        None => (None, s),
    };
    let (host, port) = if let Some(stripped) = rest.strip_prefix('[') {
        let end = stripped.find(']')?;
        let host = &stripped[..end];
        let after = &stripped[end + 1..];
        let port = match after.strip_prefix(':') {
            Some(p) => parse_port(p)?,
            None if after.is_empty() => DEFAULT_PORT,
            None => return None,
        };
        (host, port)
    } else if rest.matches(':').count() == 1 {
        let (h, p) = rest.split_once(':')?;
        (h, parse_port(p)?)
    } else {
        // 콜론이 없거나(이름·IPv4) 여러 개(대괄호 없는 IPv6)인 경우.
        (rest, DEFAULT_PORT)
    };
    // '-'로 시작하는 주소는 ssh가 옵션으로 읽을 수 있으므로 받지 않는다.
    if host.is_empty() || host.starts_with('-') || host.chars().any(|c| c.is_whitespace()) {
        return None;
    }
    Some(Target {
        host: host.to_string(),
        port,
        username,
    })
}

/// 호스트와 포트를 입력란에 넣을 문자열로 만든다.
pub fn format_target(host: &str, port: u16) -> String {
    let bracketed = host.contains(':');
    match (bracketed, port == DEFAULT_PORT) {
        (false, true) => host.to_string(),
        (false, false) => format!("{host}:{port}"),
        (true, true) => format!("[{host}]"),
        (true, false) => format!("[{host}]:{port}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(host: &str, port: u16, user: Option<&str>) -> Option<Target> {
        Some(Target {
            host: host.into(),
            port,
            username: user.map(Into::into),
        })
    }

    #[test]
    fn parses_targets() {
        assert_eq!(parse_target(" mac-mini.local "), t("mac-mini.local", 5900, None));
        assert_eq!(parse_target("192.168.0.5:5901"), t("192.168.0.5", 5901, None));
        assert_eq!(parse_target("host:1"), t("host", 5901, None));
        assert_eq!(parse_target("vnc://kim@host:5999/"), t("host", 5999, Some("kim")));
        assert_eq!(parse_target("VNC://kim:pw@host"), t("host", 5900, Some("kim")));
        assert_eq!(parse_target("[fe80::1]:5902"), t("fe80::1", 5902, None));
        assert_eq!(parse_target("fe80::1"), t("fe80::1", 5900, None));
        assert_eq!(parse_target(""), None);
        assert_eq!(parse_target("http://host"), None);
        assert_eq!(parse_target("host:99999"), None);
        assert_eq!(parse_target("bad host"), None);
        assert_eq!(parse_target("vnc://-oProxyCommand=x"), None);
    }

    #[test]
    fn credential_keys_round_trip() {
        assert_eq!(credential_key_for("MacMini.local", 5900), "ScreenShareWin:macmini.local:5900");
        assert_eq!(
            parse_credential_key("ScreenShareWin:192.168.0.5:5901"),
            Some(("192.168.0.5".to_string(), 5901))
        );
        assert_eq!(
            parse_credential_key(&credential_key_for("fe80::1", 5900)),
            Some(("fe80::1".to_string(), 5900))
        );
        // 다른 프로그램의 자격 증명이나 깨진 이름은 받아들이지 않는다.
        assert_eq!(parse_credential_key("git:https://github.com"), None);
        assert_eq!(parse_credential_key("ScreenShareWin:host"), None);
        assert_eq!(parse_credential_key("ScreenShareWin::5900"), None);
        assert_eq!(parse_credential_key("ScreenShareWin:host:notaport"), None);
        let c = SavedConnection { host: "A".into(), port: 5900, ..Default::default() };
        assert_eq!(parse_credential_key(&c.credential_key()), Some(("a".to_string(), 5900)));
    }

    #[test]
    fn formats_targets() {
        assert_eq!(format_target("host", 5900), "host");
        assert_eq!(format_target("host", 5901), "host:5901");
        assert_eq!(format_target("fe80::1", 5900), "[fe80::1]");
        assert_eq!(format_target("fe80::1", 5901), "[fe80::1]:5901");
        for s in ["host", "host:5901", "[fe80::1]:5901"] {
            let p = parse_target(s).unwrap();
            assert_eq!(format_target(&p.host, p.port), s);
        }
    }

    #[test]
    fn config_round_trip_and_defaults() {
        let dir = std::env::temp_dir().join(format!("sswin-test-{}", std::process::id()));
        let path = dir.join("config.json");
        assert_eq!(Config::load(&path), Config::default());
        let mut c = Config::default();
        c.settings.set_quality(Quality::Low);
        c.remember(SavedConnection {
            host: "a".into(),
            port: 5900,
            ..Default::default()
        });
        c.remember(SavedConnection {
            host: "b".into(),
            port: 5900,
            ..Default::default()
        });
        c.remember(SavedConnection {
            host: "A".into(),
            port: 5900,
            username: "u".into(),
            ..Default::default()
        });
        assert_eq!(c.connections.len(), 2);
        assert_eq!(c.connections[0].label(), "u@A");
        c.save(&path).unwrap();
        assert_eq!(Config::load(&path), c);
        // 일부 필드만 있는 파일도 읽힌다.
        fs::write(&path, r#"{"settings":{"quality":"medium"}}"#).unwrap();
        let partial = Config::load(&path);
        assert_eq!(partial.settings.quality(), Quality::Medium);
        assert!(partial.settings.fit_to_window);
        let _ = fs::remove_dir_all(&dir);
    }
}
