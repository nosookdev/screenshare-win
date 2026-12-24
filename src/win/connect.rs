//! 연결 창과 설정 창.

use std::net::{Shutdown, TcpStream};
use std::path::Path;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DialogBoxIndirectParamW, EndDialog, GetWindowLongPtrW, PostMessageW, SendMessageW,
    SetWindowLongPtrW, GWLP_USERDATA, ICON_BIG, ICON_SMALL, IDCANCEL, IDOK, MB_ICONWARNING,
    MB_OK, WM_APP, WM_CLOSE, WM_COMMAND, WM_INITDIALOG, WM_SETICON,
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetWindowRect, SetForegroundWindow, TrackPopupMenu,
    MF_STRING, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_TOPALIGN,
};

use screenshare_core::config::{
    credential_key_for, format_target, parse_target, Config, SavedConnection, Settings,
};
use screenshare_core::keymap::ModifierLayout;
use screenshare_core::rfb::{
    self, ConnectOptions, EncodingPreset, Quality, Reader, RfbError, ServerInfo, Writer,
};
use screenshare_core::transfer::{explain_tunnel_error, tunnel_args, Remote};
use screenshare_core::tunnel;

use super::dialog::{self, DialogTemplate};
use super::files;
use super::{app_icon, cred, hinstance, message_box};

/// 연결에 성공해 세션 창으로 넘길 것들.
pub struct SessionStart {
    pub reader: Reader,
    pub writer: Writer,
    pub info: ServerInfo,
    pub host_label: String,
    /// 파일 전송(SSH)에 다시 쓰는 접속 정보. 메모리에만 둔다.
    pub host: String,
    pub username: String,
    pub password: String,
    /// 화면 통신이 SSH로 암호화되어 있는지.
    pub encrypted: bool,
}

const ID_LIST: i32 = 100;
const ID_HOST: i32 = 101;
const ID_USER: i32 = 102;
const ID_PASS: i32 = 103;
const ID_SAVE: i32 = 104;
const ID_STATUS: i32 = 105;
const ID_SETTINGS: i32 = 106;
const ID_DELETE: i32 = 107;
const ID_HINT: i32 = 108;
const ID_LOAD: i32 = 109;

const WM_CONNECT_RESULT: u32 = WM_APP + 1;

const LB_ADDSTRING: u32 = 0x0180;
const LB_RESETCONTENT: u32 = 0x0184;
const LB_SETCURSEL: u32 = 0x0186;
const LB_GETCURSEL: u32 = 0x0188;
const LBN_SELCHANGE: u32 = 1;
const LBN_DBLCLK: u32 = 2;
const CB_ADDSTRING: u32 = 0x0143;
const CB_GETCURSEL: u32 = 0x0147;
const CB_SETCURSEL: u32 = 0x014E;

type ConnectOutcome = (u32, rfb::Result<(Reader, Writer, ServerInfo)>);

struct State<'a> {
    config: &'a mut Config,
    path: &'a Path,
    initial: Option<String>,
    auto_connect: bool,
    /// 진행 중인 시도의 번호. 취소하면 올려서 늦게 온 결과를 버린다.
    attempt: u32,
    connecting: bool,
    pending: Option<SavedConnection>,
    pending_password: String,
    pending_encrypted: bool,
    /// 진행 중인 SSH 연결. 취소하면 끊는다.
    tunnel: Arc<Mutex<Option<TcpStream>>>,
    result: Option<SessionStart>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 연결 창을 띄운다. 사용자가 닫으면 `None`.
pub fn show(
    config: &mut Config,
    path: &Path,
    initial: Option<String>,
    auto_connect: bool,
) -> Option<SessionStart> {
    let mut t = DialogTemplate::new(&super::titled(), 264, 240, true);
    t.label("최근 연결(&R):", 0xFFFF, 7, 7, 250, 8);
    t.listbox(ID_LIST as u16, 7, 18, 250, 62);
    t.label("연결 대상(&H):", 0xFFFF, 7, 89, 62, 8);
    t.edit(ID_HOST as u16, 72, 87, 185, 13, 0);
    t.text("예: 192.168.0.10, mac-mini.local, 주소:포트", ID_HINT as u16, 72, 102, 185, 8);
    t.label("사용자 이름(&U):", 0xFFFF, 7, 118, 62, 8);
    t.edit(ID_USER as u16, 72, 116, 185, 13, 0);
    t.label("암호(&P):", 0xFFFF, 7, 136, 62, 8);
    t.edit(ID_PASS as u16, 72, 134, 185, 13, dialog::ES_PASSWORD);
    t.checkbox("암호를 Windows 자격 증명 관리자에 저장(&M)", ID_SAVE as u16, 72, 151, 185, 10);
    t.button("저장된 자격 증명 불러오기(&L)...", ID_LOAD as u16, 72, 165, 118, 14, false);
    t.text("", ID_STATUS as u16, 7, 185, 250, 26);
    t.button("설정(&S)...", ID_SETTINGS as u16, 7, 219, 50, 14, false);
    t.button("목록에서 삭제(&D)", ID_DELETE as u16, 61, 219, 66, 14, false);
    t.button("연결", IDOK as u16, 153, 219, 50, 14, true);
    t.button("닫기", IDCANCEL as u16, 207, 219, 50, 14, false);

    let mut state = State {
        config,
        path,
        initial,
        auto_connect,
        attempt: 0,
        connecting: false,
        pending: None,
        pending_password: String::new(),
        pending_encrypted: false,
        tunnel: Arc::default(),
        result: None,
    };
    unsafe {
        DialogBoxIndirectParamW(
            hinstance(),
            t.as_ptr(),
            null_mut(),
            Some(connect_proc),
            &mut state as *mut State as LPARAM,
        );
    }
    state.result
}

unsafe fn state<'a>(dlg: HWND) -> Option<&'a mut State<'a>> {
    let p = GetWindowLongPtrW(dlg, GWLP_USERDATA) as *mut State;
    p.as_mut()
}

unsafe fn fill_list(dlg: HWND, config: &Config) {
    dialog::send(dlg, ID_LIST, LB_RESETCONTENT, 0, 0);
    for c in &config.connections {
        let label = super::wide(&c.label());
        dialog::send(dlg, ID_LIST, LB_ADDSTRING, 0, label.as_ptr() as isize);
    }
}

unsafe fn fill_fields(dlg: HWND, c: &SavedConnection) {
    dialog::set_text(dlg, ID_HOST, &format_target(&c.host, c.port));
    dialog::set_text(dlg, ID_USER, &c.username);
    let password = if c.password_saved {
        cred::load(&c.credential_key()).unwrap_or_default()
    } else {
        String::new()
    };
    dialog::set_text(dlg, ID_PASS, &password);
    dialog::set_checked(dlg, ID_SAVE, c.password_saved);
}

/// 저장된 자격 증명 하나를 입력란에 채운다. `replace_user`가 꺼져 있으면
/// 이미 적혀 있는 사용자 이름은 그대로 둔다.
unsafe fn apply_saved(dlg: HWND, saved: &cred::Saved, replace_user: bool) -> bool {
    let Some((username, password)) = cred::load_full(&saved.key) else {
        return false;
    };
    dialog::set_text(dlg, ID_HOST, &format_target(&saved.host, saved.port));
    if replace_user || dialog::get_text(dlg, ID_USER).trim().is_empty() {
        dialog::set_text(dlg, ID_USER, &username);
    }
    dialog::set_text(dlg, ID_PASS, &password);
    dialog::set_checked(dlg, ID_SAVE, true);
    true
}

fn saved_label(saved: &cred::Saved) -> String {
    let target = format_target(&saved.host, saved.port);
    if saved.username.is_empty() {
        target
    } else {
        format!("{}@{}", saved.username, target)
    }
}

/// [저장된 자격 증명 불러오기]: 이 프로그램이 자격 증명 관리자에 저장한 것 중에서
/// 입력한 주소와 맞는 것을 채우고, 맞는 것이 없으면 목록에서 고르게 한다.
unsafe fn load_saved(dlg: HWND) {
    let all = cred::list();
    if all.is_empty() {
        dialog::set_text(
            dlg,
            ID_STATUS,
            "저장된 자격 증명이 없습니다. 연결할 때 \"암호를 Windows 자격 증명 관리자에 저장\"을 체크하면 저장됩니다.",
        );
        return;
    }
    let typed = parse_target(&dialog::get_text(dlg, ID_HOST))
        .map(|t| credential_key_for(&t.host, t.port));
    let matched = typed.and_then(|key| all.iter().position(|s| s.key == key));
    let index = match matched {
        Some(i) => i,
        None if all.len() == 1 => 0,
        None => {
            // 버튼 바로 아래에 목록을 띄워 고르게 한다.
            let menu = CreatePopupMenu();
            for (i, saved) in all.iter().enumerate() {
                let label = super::wide(&saved_label(saved));
                AppendMenuW(menu, MF_STRING, i + 1, label.as_ptr());
            }
            let mut rc: RECT = std::mem::zeroed();
            GetWindowRect(dialog::item(dlg, ID_LOAD), &mut rc);
            SetForegroundWindow(dlg);
            let chosen = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_LEFTALIGN | TPM_TOPALIGN,
                rc.left,
                rc.bottom,
                0,
                dlg,
                std::ptr::null(),
            );
            DestroyMenu(menu);
            if chosen <= 0 {
                return;
            }
            chosen as usize - 1
        }
    };
    let saved = &all[index];
    if apply_saved(dlg, saved, true) {
        dialog::set_text(
            dlg,
            ID_STATUS,
            &format!("저장된 자격 증명을 불러왔습니다: {}", saved_label(saved)),
        );
        SetFocus(dialog::item(dlg, IDOK));
    } else {
        dialog::set_text(dlg, ID_STATUS, "자격 증명을 읽지 못했습니다.");
    }
}

unsafe fn set_busy(dlg: HWND, busy: bool) {
    for id in [ID_LIST, ID_HOST, ID_USER, ID_PASS, ID_SAVE, ID_LOAD, ID_SETTINGS, ID_DELETE, IDOK] {
        EnableWindow(dialog::item(dlg, id), (!busy) as i32);
    }
    dialog::set_text(dlg, IDCANCEL, if busy { "취소" } else { "닫기" });
}

/// SSH로 감싼 연결을 만들고 그 위에서 화면 공유에 로그인한다.
fn connect_encrypted(
    remote: &Remote,
    opts: &ConnectOptions,
    slot: &Mutex<Option<TcpStream>>,
) -> rfb::Result<(Reader, Writer, ServerInfo)> {
    let mut command = files::prepared("ssh.exe", &opts.password).map_err(RfbError::Tunnel)?;
    command.args(tunnel_args(remote, opts.port));
    let tunnel = tunnel::open(command)
        .map_err(|e| RfbError::Tunnel(format!("ssh를 실행하지 못했습니다: {e}")))?;
    let stream = tunnel.stream.try_clone()?;
    // 처음 보는 Mac이면 사용자가 지문을 확인하는 동안 기다려야 한다.
    stream.set_read_timeout(Some(Duration::from_secs(180)))?;
    stream.set_write_timeout(Some(Duration::from_secs(30)))?;
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(stream.try_clone()?);
    rfb::connect_over(stream, opts).map_err(|e| {
        let _ = tunnel.stream.shutdown(Shutdown::Both);
        match e {
            // 통신이 끊긴 이유는 대개 ssh의 오류 출력에 있다.
            RfbError::Io(io) => match tunnel.failure() {
                Some(text) if !text.trim().is_empty() => {
                    files::log(&format!("암호화 연결 실패: {}", text.trim().replace('\n', " / ")));
                    RfbError::Tunnel(explain_tunnel_error(&text))
                }
                _ => RfbError::Io(io),
            },
            other => other,
        }
    })
}

/// 연결을 취소한다. 늦게 온 결과는 시도 번호로 걸러진다.
fn abandon(st: &mut State) {
    st.connecting = false;
    st.attempt += 1;
    if let Some(s) = st.tunnel.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = s.shutdown(Shutdown::Both);
    }
}

unsafe fn begin_connect(dlg: HWND, st: &mut State) {
    let input = dialog::get_text(dlg, ID_HOST);
    let Some(target) = parse_target(&input) else {
        dialog::set_text(dlg, ID_STATUS, "연결 대상을 입력하세요. 예: 192.168.0.10 또는 mac-mini.local");
        SetFocus(dialog::item(dlg, ID_HOST));
        return;
    };
    let mut username = dialog::get_text(dlg, ID_USER).trim().to_string();
    if username.is_empty() {
        if let Some(u) = &target.username {
            username = u.clone();
            dialog::set_text(dlg, ID_USER, &username);
        }
    }
    let mut password = dialog::get_text(dlg, ID_PASS);
    // 암호를 비워 둔 채 연결하면 이 주소로 저장해 둔 자격 증명을 쓴다.
    if password.is_empty() {
        if let Some((saved_user, saved_password)) =
            cred::load_full(&credential_key_for(&target.host, target.port))
        {
            if username.is_empty() {
                username = saved_user;
                dialog::set_text(dlg, ID_USER, &username);
            }
            password = saved_password;
            dialog::set_text(dlg, ID_PASS, &password);
            dialog::set_checked(dlg, ID_SAVE, true);
        }
    }
    let encrypted = st.config.settings.use_ssh_tunnel;
    if encrypted && username.is_empty() {
        dialog::set_text(dlg, ID_STATUS, "암호화 연결에는 Mac 사용자 이름과 암호가 필요합니다. VNC 암호만 쓰려면 설정에서 \"SSH로 암호화해서 연결\"을 끄세요.");
        SetFocus(dialog::item(dlg, ID_USER));
        return;
    }
    let remote = st.config.settings.ssh_remote(&target.host, &username);
    let mut opts = ConnectOptions::new(target.host.clone(), target.port);
    opts.username = username.clone();
    opts.password = password.clone();
    opts.quality = st.config.settings.quality();
    opts.encodings = st.config.settings.encodings();
    opts.cursor_updates = st.config.settings.remote_cursor;

    st.pending = Some(SavedConnection {
        host: target.host.clone(),
        port: target.port,
        username,
        password_saved: dialog::is_checked(dlg, ID_SAVE),
        last_used: now(),
    });
    st.pending_password = password;
    st.pending_encrypted = encrypted;
    st.tunnel = Arc::default();
    let slot = st.tunnel.clone();
    st.attempt += 1;
    st.connecting = true;
    set_busy(dlg, true);
    dialog::set_text(
        dlg,
        ID_STATUS,
        &format!(
            "{}에 {}연결하는 중...",
            format_target(&target.host, target.port),
            if encrypted { "암호화해서 " } else { "암호화 없이 " }
        ),
    );

    let attempt = st.attempt;
    let hwnd = dlg as isize;
    thread::spawn(move || {
        let result = if encrypted {
            connect_encrypted(&remote, &opts, &slot)
        } else {
            rfb::connect(&opts)
        };
        let outcome: Box<ConnectOutcome> = Box::new((attempt, result));
        let raw = Box::into_raw(outcome);
        // 창이 이미 닫혔다면 결과를 직접 정리한다.
        if unsafe { PostMessageW(hwnd as HWND, WM_CONNECT_RESULT, 0, raw as LPARAM) } == 0 {
            let outcome = unsafe { Box::from_raw(raw) };
            if let Ok((_, writer, _)) = &outcome.1 {
                writer.shutdown();
            }
        }
    });
}

unsafe fn finish_connect(dlg: HWND, st: &mut State, outcome: Box<ConnectOutcome>) {
    let (attempt, result) = *outcome;
    if attempt != st.attempt || !st.connecting {
        // 취소된 시도.
        if let Ok((_, writer, _)) = &result {
            writer.shutdown();
        }
        return;
    }
    st.connecting = false;
    match result {
        Ok((reader, writer, info)) => {
            let mut entry = st.pending.take().unwrap_or_default();
            let key = entry.credential_key();
            if entry.password_saved {
                entry.password_saved = cred::save(&key, &entry.username, &st.pending_password);
            } else {
                cred::delete(&key);
            }
            let password = std::mem::take(&mut st.pending_password);
            let host_label = format_target(&entry.host, entry.port);
            let (host, username) = (entry.host.clone(), entry.username.clone());
            st.config.remember(entry);
            let _ = st.config.save(st.path);
            st.result = Some(SessionStart {
                reader,
                writer,
                info,
                host_label,
                host,
                username,
                password,
                encrypted: st.pending_encrypted,
            });
            EndDialog(dlg, 1);
        }
        Err(e) => {
            set_busy(dlg, false);
            dialog::set_text(dlg, ID_STATUS, &e.to_string());
            let focus = if matches!(e, rfb::RfbError::Auth(_)) { ID_PASS } else { ID_HOST };
            SetFocus(dialog::item(dlg, focus));
        }
    }
}

unsafe extern "system" fn connect_proc(dlg: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> isize {
    match msg {
        WM_INITDIALOG => {
            SetWindowLongPtrW(dlg, GWLP_USERDATA, lparam);
            let icon = app_icon();
            SendMessageW(dlg, WM_SETICON, ICON_BIG as usize, icon as isize);
            SendMessageW(dlg, WM_SETICON, ICON_SMALL as usize, icon as isize);
            if let Some(st) = state(dlg) {
                fill_list(dlg, st.config);
                if let Some(initial) = st.initial.take() {
                    if let Some(t) = parse_target(&initial) {
                        dialog::set_text(dlg, ID_HOST, &format_target(&t.host, t.port));
                        dialog::set_text(dlg, ID_USER, &t.username.unwrap_or_default());
                        // 명령줄로 받은 주소에도 저장해 둔 자격 증명을 채운다.
                        if let Some(saved) = cred::list()
                            .into_iter()
                            .find(|s| s.key == credential_key_for(&t.host, t.port))
                        {
                            apply_saved(dlg, &saved, false);
                        }
                    }
                } else if let Some(first) = st.config.connections.first() {
                    dialog::send(dlg, ID_LIST, LB_SETCURSEL, 0, 0);
                    fill_fields(dlg, first);
                }
            }
            let focus = if dialog::get_text(dlg, ID_HOST).is_empty() {
                ID_HOST
            } else if dialog::get_text(dlg, ID_USER).is_empty() {
                ID_USER
            } else {
                ID_PASS
            };
            SetFocus(dialog::item(dlg, focus));
            if let Some(st) = state(dlg) {
                if st.auto_connect && focus != ID_HOST {
                    PostMessageW(dlg, WM_COMMAND, IDOK as usize, 0);
                }
            }
            0
        }
        WM_CONNECT_RESULT => {
            let outcome = Box::from_raw(lparam as *mut ConnectOutcome);
            match state(dlg) {
                Some(st) => finish_connect(dlg, st, outcome),
                None => {
                    if let Ok((_, writer, _)) = &outcome.1 {
                        writer.shutdown();
                    }
                }
            }
            1
        }
        WM_COMMAND => {
            let id = (wparam & 0xFFFF) as i32;
            let code = ((wparam >> 16) & 0xFFFF) as u32;
            let Some(st) = state(dlg) else { return 0 };
            match id {
                IDOK => {
                    if !st.connecting {
                        begin_connect(dlg, st);
                    }
                }
                IDCANCEL => {
                    if st.connecting {
                        abandon(st);
                        set_busy(dlg, false);
                        dialog::set_text(dlg, ID_STATUS, "연결을 취소했습니다.");
                    } else {
                        EndDialog(dlg, 0);
                    }
                }
                ID_LIST if code == LBN_SELCHANGE || code == LBN_DBLCLK => {
                    let sel = dialog::send(dlg, ID_LIST, LB_GETCURSEL, 0, 0);
                    if sel >= 0 {
                        if let Some(c) = st.config.connections.get(sel as usize).cloned() {
                            fill_fields(dlg, &c);
                            dialog::set_text(dlg, ID_STATUS, "");
                            if code == LBN_DBLCLK && !st.connecting {
                                begin_connect(dlg, st);
                            }
                        }
                    }
                }
                ID_LOAD => load_saved(dlg),
                ID_DELETE => {
                    let sel = dialog::send(dlg, ID_LIST, LB_GETCURSEL, 0, 0);
                    if sel >= 0 && (sel as usize) < st.config.connections.len() {
                        let removed = st.config.connections.remove(sel as usize);
                        cred::delete(&removed.credential_key());
                        let _ = st.config.save(st.path);
                        fill_list(dlg, st.config);
                        for id in [ID_HOST, ID_USER, ID_PASS] {
                            dialog::set_text(dlg, id, "");
                        }
                        dialog::set_checked(dlg, ID_SAVE, false);
                    }
                }
                ID_SETTINGS => {
                    if show_settings(dlg, &mut st.config.settings) {
                        if let Err(e) = st.config.save(st.path) {
                            message_box(
                                dlg,
                                &format!("설정을 저장하지 못했습니다: {e}"),
                                MB_OK | MB_ICONWARNING,
                            );
                        }
                    }
                }
                _ => return 0,
            }
            1
        }
        #[cfg(feature = "selftest")]
        super::selftest::WM_SELFTEST_SHOT => {
            super::selftest::shot(dlg, wparam);
            1
        }
        WM_CLOSE => {
            if let Some(st) = state(dlg) {
                abandon(st);
            }
            EndDialog(dlg, 0);
            1
        }
        _ => 0,
    }
}

// ───────────────────────── 설정 창 ─────────────────────────

const ID_QUALITY: i32 = 201;
const ID_ENCODING: i32 = 202;
const ID_FIT: i32 = 203;
const ID_MODIFIERS: i32 = 204;
const ID_GRAB: i32 = 205;
const ID_HANGUL: i32 = 206;
const ID_CLIPBOARD: i32 = 207;
const ID_VIEW_ONLY: i32 = 208;
const ID_WHEEL: i32 = 209;
const ID_ENCRYPT: i32 = 210;

/// 설정 창의 휠 속도 목록: (표시 이름, 휠 한 칸에 보낼 스크롤 횟수).
const WHEEL_SPEEDS: [(&str, u32); 5] = [
    ("느리게", 2),
    ("보통", 5),
    ("빠르게", 10),
    ("매우 빠르게", 20),
    ("가장 빠르게", 40),
];

/// 설정 창을 띄운다. 확인을 누르면 `settings`를 고치고 true.
pub fn show_settings(owner: HWND, settings: &mut Settings) -> bool {
    let mut t = DialogTemplate::new("설정", 250, 264, false);
    t.group("화면", 7, 5, 236, 66);
    t.label("품질(&Q):", 0xFFFF, 15, 20, 50, 8);
    t.combo(ID_QUALITY as u16, 68, 18, 167, 80);
    t.label("전송 방식(&E):", 0xFFFF, 15, 37, 50, 8);
    t.combo(ID_ENCODING as u16, 68, 35, 167, 80);
    t.checkbox("원격 화면을 창 크기에 맞추기(&F)", ID_FIT as u16, 15, 54, 220, 10);
    t.group("키보드와 마우스", 7, 76, 236, 85);
    t.label("수정 키(&K):", 0xFFFF, 15, 91, 50, 8);
    t.combo(ID_MODIFIERS as u16, 68, 89, 167, 80);
    t.checkbox("Windows 키와 Alt+Tab을 원격 Mac으로 보내기(&W)", ID_GRAB as u16, 15, 109, 220, 10);
    t.checkbox("한글을 Windows 입력기로 조합해서 보내기 (권장)(&I)", ID_HANGUL as u16, 15, 124, 220, 10);
    t.label("휠 속도(&H):", 0xFFFF, 15, 142, 50, 8);
    t.combo(ID_WHEEL as u16, 68, 140, 167, 90);
    t.group("연결과 기타", 7, 166, 236, 67);
    t.checkbox("클립보드 텍스트 자동 동기화(&C)", ID_CLIPBOARD as u16, 15, 180, 220, 10);
    t.checkbox("관찰 모드로 시작 (키보드·마우스를 보내지 않음)(&O)", ID_VIEW_ONLY as u16, 15, 195, 220, 10);
    t.checkbox("SSH로 암호화해서 연결 (권장, Mac의 원격 로그인 필요)(&S)", ID_ENCRYPT as u16, 15, 210, 220, 10);
    t.text(&format!("버전 {}", super::APP_VERSION), 0xFFFF, 9, 246, 120, 8);
    t.button("확인", IDOK as u16, 139, 243, 50, 14, true);
    t.button("취소", IDCANCEL as u16, 193, 243, 50, 14, false);
    unsafe {
        DialogBoxIndirectParamW(
            hinstance(),
            t.as_ptr(),
            owner,
            Some(settings_proc),
            settings as *mut Settings as LPARAM,
        ) == 1
    }
}

unsafe fn add_items(dlg: HWND, id: i32, items: &[&str], selected: usize) {
    for s in items {
        let w = super::wide(s);
        dialog::send(dlg, id, CB_ADDSTRING, 0, w.as_ptr() as isize);
    }
    dialog::send(dlg, id, CB_SETCURSEL, selected, 0);
}

unsafe extern "system" fn settings_proc(dlg: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> isize {
    match msg {
        WM_INITDIALOG => {
            SetWindowLongPtrW(dlg, GWLP_USERDATA, lparam);
            let s = &*(lparam as *const Settings);
            add_items(
                dlg,
                ID_QUALITY,
                &["최고 (풀 컬러)", "중간 (16비트 색상)", "낮음 (256색, 느린 회선용)"],
                match s.quality() {
                    Quality::Full => 0,
                    Quality::Medium => 1,
                    Quality::Low => 2,
                },
            );
            add_items(
                dlg,
                ID_ENCODING,
                &["자동 (압축 사용, 권장)", "호환 (압축 없음, 화면이 깨질 때)"],
                match s.encodings() {
                    EncodingPreset::Auto => 0,
                    EncodingPreset::Compatible => 1,
                },
            );
            add_items(
                dlg,
                ID_MODIFIERS,
                &["Alt → Command, Win → Option", "Win → Command, Alt → Option"],
                match s.modifier_layout() {
                    ModifierLayout::AltIsCommand => 0,
                    ModifierLayout::WinIsCommand => 1,
                },
            );
            dialog::set_checked(dlg, ID_FIT, s.fit_to_window);
            dialog::set_checked(dlg, ID_GRAB, s.grab_system_keys);
            dialog::set_checked(dlg, ID_HANGUL, s.local_ime);
            // 목록에 없는 값(설정 파일에서 직접 고친 경우)은 가장 가까운 항목을 고른다.
            let names: Vec<&str> = WHEEL_SPEEDS.iter().map(|(n, _)| *n).collect();
            let nearest = WHEEL_SPEEDS
                .iter()
                .enumerate()
                .min_by_key(|(_, (_, v))| v.abs_diff(s.wheel_speed))
                .map(|(i, _)| i)
                .unwrap_or(1);
            add_items(dlg, ID_WHEEL, &names, nearest);
            dialog::set_checked(dlg, ID_CLIPBOARD, s.clipboard_sync);
            dialog::set_checked(dlg, ID_VIEW_ONLY, s.view_only);
            dialog::set_checked(dlg, ID_ENCRYPT, s.use_ssh_tunnel);
            1
        }
        WM_COMMAND => match (wparam & 0xFFFF) as i32 {
            IDOK => {
                let s = &mut *(GetWindowLongPtrW(dlg, GWLP_USERDATA) as *mut Settings);
                s.set_quality(match dialog::send(dlg, ID_QUALITY, CB_GETCURSEL, 0, 0) {
                    1 => Quality::Medium,
                    2 => Quality::Low,
                    _ => Quality::Full,
                });
                s.set_encodings(match dialog::send(dlg, ID_ENCODING, CB_GETCURSEL, 0, 0) {
                    1 => EncodingPreset::Compatible,
                    _ => EncodingPreset::Auto,
                });
                s.set_modifier_layout(match dialog::send(dlg, ID_MODIFIERS, CB_GETCURSEL, 0, 0) {
                    1 => ModifierLayout::WinIsCommand,
                    _ => ModifierLayout::AltIsCommand,
                });
                s.fit_to_window = dialog::is_checked(dlg, ID_FIT);
                s.grab_system_keys = dialog::is_checked(dlg, ID_GRAB);
                s.local_ime = dialog::is_checked(dlg, ID_HANGUL);
                let picked = dialog::send(dlg, ID_WHEEL, CB_GETCURSEL, 0, 0);
                if let Some((_, v)) = WHEEL_SPEEDS.get(picked.max(0) as usize) {
                    // 고른 항목이 기존 값과 같은 구간이면 직접 적어 둔 값을 건드리지 않는다.
                    let current = WHEEL_SPEEDS
                        .iter()
                        .min_by_key(|(_, w)| w.abs_diff(s.wheel_speed))
                        .map(|(_, w)| *w);
                    if current != Some(*v) {
                        s.wheel_speed = *v;
                    }
                }
                s.clipboard_sync = dialog::is_checked(dlg, ID_CLIPBOARD);
                s.view_only = dialog::is_checked(dlg, ID_VIEW_ONLY);
                s.use_ssh_tunnel = dialog::is_checked(dlg, ID_ENCRYPT);
                EndDialog(dlg, 1);
                1
            }
            IDCANCEL => {
                EndDialog(dlg, 0);
                1
            }
            _ => 0,
        },
        #[cfg(feature = "selftest")]
        super::selftest::WM_SELFTEST_SHOT => {
            super::selftest::shot(dlg, wparam);
            1
        }
        _ => 0,
    }
}
