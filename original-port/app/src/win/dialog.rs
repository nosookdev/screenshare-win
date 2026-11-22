//! 메모리에서 대화 상자 템플릿(DLGTEMPLATEEX)을 만드는 도우미.
//!
//! 좌표는 대화 상자 단위라 글꼴·DPI에 맞춰 자동으로 커진다.

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetDlgItem, GetDlgItemTextW, SendDlgItemMessageW, SetDlgItemTextW, DLGTEMPLATE,
};

use super::{from_wide, wide};

// 창 스타일 (windows-sys의 타입 차이를 피하려고 숫자로 둔다).
pub const WS_CHILD: u32 = 0x4000_0000;
pub const WS_VISIBLE: u32 = 0x1000_0000;
pub const WS_TABSTOP: u32 = 0x0001_0000;
pub const WS_GROUP: u32 = 0x0002_0000;
pub const WS_VSCROLL: u32 = 0x0020_0000;
pub const WS_BORDER: u32 = 0x0080_0000;
const WS_POPUP: u32 = 0x8000_0000;
const WS_CAPTION: u32 = 0x00C0_0000;
const WS_SYSMENU: u32 = 0x0008_0000;
const WS_MINIMIZEBOX: u32 = 0x0002_0000;
const DS_SETFONT: u32 = 0x40;
const DS_MODALFRAME: u32 = 0x80;
const DS_CENTER: u32 = 0x0800;
const WS_EX_APPWINDOW: u32 = 0x0004_0000;
const WS_EX_CLIENTEDGE: u32 = 0x0000_0200;

pub const ES_AUTOHSCROLL: u32 = 0x80;
pub const ES_PASSWORD: u32 = 0x20;
pub const BS_DEFPUSHBUTTON: u32 = 0x1;
pub const BS_AUTOCHECKBOX: u32 = 0x3;
pub const BS_GROUPBOX: u32 = 0x7;
pub const LBS_NOTIFY: u32 = 0x1;
pub const LBS_NOINTEGRALHEIGHT: u32 = 0x100;
pub const CBS_DROPDOWNLIST: u32 = 0x3;
pub const SS_NOPREFIX: u32 = 0x80;

const CLASS_BUTTON: u16 = 0x0080;
const CLASS_EDIT: u16 = 0x0081;
const CLASS_STATIC: u16 = 0x0082;
const CLASS_LISTBOX: u16 = 0x0083;
const CLASS_COMBOBOX: u16 = 0x0085;

pub struct DialogTemplate {
    words: Vec<u16>,
    count_at: usize,
    count: u16,
    /// 완성된 템플릿(4바이트 정렬 보장용).
    built: Vec<u32>,
}

impl DialogTemplate {
    /// `main_window`이면 작업 표시줄에 나타나고 최소화할 수 있다.
    pub fn new(title: &str, w: i16, h: i16, main_window: bool) -> DialogTemplate {
        let mut style = DS_SETFONT | DS_MODALFRAME | DS_CENTER | WS_POPUP | WS_CAPTION | WS_SYSMENU;
        let mut ex_style = 0u32;
        if main_window {
            style |= WS_MINIMIZEBOX;
            ex_style |= WS_EX_APPWINDOW;
        }
        let mut t = DialogTemplate {
            words: Vec::new(),
            count_at: 0,
            count: 0,
            built: Vec::new(),
        };
        t.words.extend_from_slice(&[1, 0xFFFF]);
        t.dword(0);
        t.dword(ex_style);
        t.dword(style);
        t.count_at = t.words.len();
        t.words.push(0);
        t.words.extend_from_slice(&[0, 0, w as u16, h as u16]);
        t.words.push(0); // 메뉴 없음
        t.words.push(0); // 기본 대화 상자 클래스
        t.string(title);
        t.words.push(9); // 글꼴 크기(pt)
        t.words.push(400); // 굵기
        t.words.push(0x0100); // 기울임 0, 문자 집합 DEFAULT_CHARSET(1)
        t.string("Segoe UI");
        t
    }

    fn dword(&mut self, v: u32) {
        self.words.push(v as u16);
        self.words.push((v >> 16) as u16);
    }

    fn string(&mut self, s: &str) {
        self.words.extend(s.encode_utf16());
        self.words.push(0);
    }

    #[allow(clippy::too_many_arguments)]
    fn item(
        &mut self,
        class: u16,
        text: &str,
        id: u16,
        x: i16,
        y: i16,
        w: i16,
        h: i16,
        style: u32,
        ex: u32,
    ) {
        if self.words.len() % 2 != 0 {
            self.words.push(0);
        }
        self.dword(0);
        self.dword(ex);
        self.dword(style | WS_CHILD | WS_VISIBLE);
        self.words
            .extend_from_slice(&[x as u16, y as u16, w as u16, h as u16]);
        self.dword(id as u32);
        self.words.extend_from_slice(&[0xFFFF, class]);
        self.string(text);
        self.words.push(0);
        self.count += 1;
    }

    pub fn label(&mut self, text: &str, id: u16, x: i16, y: i16, w: i16, h: i16) {
        self.item(CLASS_STATIC, text, id, x, y, w, h, 0, 0);
    }

    /// `&` 문자를 단축키 표시로 해석하지 않는 글자.
    pub fn text(&mut self, text: &str, id: u16, x: i16, y: i16, w: i16, h: i16) {
        self.item(CLASS_STATIC, text, id, x, y, w, h, SS_NOPREFIX, 0);
    }

    pub fn edit(&mut self, id: u16, x: i16, y: i16, w: i16, h: i16, style: u32) {
        self.item(
            CLASS_EDIT,
            "",
            id,
            x,
            y,
            w,
            h,
            style | ES_AUTOHSCROLL | WS_TABSTOP,
            WS_EX_CLIENTEDGE,
        );
    }

    pub fn button(&mut self, text: &str, id: u16, x: i16, y: i16, w: i16, h: i16, default: bool) {
        let style = if default { BS_DEFPUSHBUTTON } else { 0 };
        self.item(CLASS_BUTTON, text, id, x, y, w, h, style | WS_TABSTOP, 0);
    }

    pub fn checkbox(&mut self, text: &str, id: u16, x: i16, y: i16, w: i16, h: i16) {
        self.item(
            CLASS_BUTTON,
            text,
            id,
            x,
            y,
            w,
            h,
            BS_AUTOCHECKBOX | WS_TABSTOP,
            0,
        );
    }

    pub fn group(&mut self, text: &str, x: i16, y: i16, w: i16, h: i16) {
        self.item(
            CLASS_BUTTON,
            text,
            0xFFFF,
            x,
            y,
            w,
            h,
            BS_GROUPBOX | WS_GROUP,
            0,
        );
    }

    pub fn listbox(&mut self, id: u16, x: i16, y: i16, w: i16, h: i16) {
        self.item(
            CLASS_LISTBOX,
            "",
            id,
            x,
            y,
            w,
            h,
            LBS_NOTIFY | LBS_NOINTEGRALHEIGHT | WS_VSCROLL | WS_BORDER | WS_TABSTOP,
            0,
        );
    }

    /// 드롭다운 목록. `h`는 펼쳤을 때의 높이를 포함한다.
    pub fn combo(&mut self, id: u16, x: i16, y: i16, w: i16, h: i16) {
        self.item(
            CLASS_COMBOBOX,
            "",
            id,
            x,
            y,
            w,
            h,
            CBS_DROPDOWNLIST | WS_VSCROLL | WS_TABSTOP,
            0,
        );
    }

    pub fn as_ptr(&mut self) -> *const DLGTEMPLATE {
        self.words[self.count_at] = self.count;
        let mut bytes: Vec<u16> = self.words.clone();
        if bytes.len() % 2 != 0 {
            bytes.push(0);
        }
        self.built = bytes
            .chunks_exact(2)
            .map(|c| c[0] as u32 | (c[1] as u32) << 16)
            .collect();
        self.built.as_ptr() as *const DLGTEMPLATE
    }
}

// ───────────── 컨트롤 접근 도우미 ─────────────

pub unsafe fn set_text(dlg: HWND, id: i32, text: &str) {
    let w = wide(text);
    SetDlgItemTextW(dlg, id, w.as_ptr());
}

pub unsafe fn get_text(dlg: HWND, id: i32) -> String {
    let mut buf = [0u16; 512];
    let n = GetDlgItemTextW(dlg, id, buf.as_mut_ptr(), buf.len() as i32) as usize;
    from_wide(&buf[..n.min(buf.len())])
}

pub unsafe fn send(dlg: HWND, id: i32, msg: u32, wparam: usize, lparam: isize) -> isize {
    SendDlgItemMessageW(dlg, id, msg, wparam, lparam)
}

pub unsafe fn item(dlg: HWND, id: i32) -> HWND {
    GetDlgItem(dlg, id)
}

const BM_GETCHECK: u32 = 0x00F0;
const BM_SETCHECK: u32 = 0x00F1;

pub unsafe fn is_checked(dlg: HWND, id: i32) -> bool {
    send(dlg, id, BM_GETCHECK, 0, 0) == 1
}

pub unsafe fn set_checked(dlg: HWND, id: i32, on: bool) {
    send(dlg, id, BM_SETCHECK, on as usize, 0);
}
