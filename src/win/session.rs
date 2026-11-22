//! 원격 화면을 보여 주고 입력을 보내는 세션 창.
//!
//! 창 프로시저는 `RefCell<Session>`을 잠깐씩만 빌린다. 다른 메시지를 다시
//! 불러들일 수 있는 호출(창 크기 변경, 메시지 상자, 창 파괴)은 빌림을 놓은
//! 뒤 `Deferred`로 처리한다.

use std::cell::RefCell;
use std::collections::HashMap;
use std::mem::{size_of, zeroed};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Once};
use std::thread;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::DataExchange::*;
use windows_sys::Win32::System::Memory::*;
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, OFN_ALLOWMULTISELECT, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR,
    OPENFILENAMEW,
};
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::Input::Ime::{
    ImmAssociateContext, ImmAssociateContextEx, ImmGetContext, ImmReleaseContext,
    ImmNotifyIME, ImmSetCompositionWindow, COMPOSITIONFORM,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::{
    DragAcceptFiles, DragFinish, DragQueryFileW, ShellExecuteW, HDROP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use screenshare_core::config::{Config, Settings};
use screenshare_core::keymap::{char_keysym, keysym, modifier_keysym, special_keysym, vk};
use screenshare_core::rfb::{CursorShape, Framebuffer, Reader, Rect, ServerEvent, Writer};
use screenshare_core::scale::{self, Fit};
use screenshare_core::transfer::{parse_remote_paths, Remote};

use super::connect::{show_settings, SessionStart};
use super::keyboard::{self, SystemKeyGrab, WM_HOOK_KEY};
use super::clipbridge::ClipBridge;
use super::files::{self, Job};
use super::{app_icon, from_wide, hinstance, message_box, wide, APP_TITLE};

const WM_SERVER: u32 = WM_APP + 10;
/// 파일 전송 스레드가 끝났음을 알린다. lParam = Box<Result<String, String>>.
const WM_FILES_DONE: u32 = WM_APP + 11;
/// SSH 클립보드 연결이 스스로 끊겼다. lParam = Box<String>(이유).
const WM_CLIP_DOWN: u32 = WM_APP + 12;
/// 제목의 전송 결과 문구를 지우는 타이머.
const TIMER_STATUS: usize = 1;
/// "선택한 항목 가져오기"에서 Mac의 응답을 기다리는 타이머.
const TIMER_FETCH: usize = 2;
/// 다른 프로그램이 클립보드를 잡고 있어 못 읽었을 때 다시 시도하는 타이머.
const TIMER_CLIP_RETRY: usize = 3;
const CLASS_NAME: &str = "ScreenShareWinSession";
const CF_UNICODETEXT: u32 = 13;
/// 클립보드로 주고받는 텍스트의 최대 길이(UTF-16 단위).
const MAX_CLIPBOARD: usize = 1024 * 1024;
/// "입력으로 보내기"의 최대 글자 수.
const MAX_TYPED: usize = 4000;

const IDM_DISCONNECT: usize = 101;
const IDM_SETTINGS: usize = 102;
const IDM_FIT: usize = 110;
const IDM_ACTUAL: usize = 111;
const IDM_FULLSCREEN: usize = 112;
const IDM_CONTROL: usize = 120;
const IDM_OBSERVE: usize = 121;
const IDM_GRAB: usize = 122;
const IDM_SEND_CLIP: usize = 130;
const IDM_TYPE_CLIP: usize = 131;
const IDM_CLIP_SYNC: usize = 132;
const IDM_KEY_SPOTLIGHT: usize = 140;
const IDM_KEY_SWITCH_APP: usize = 141;
const IDM_KEY_QUIT_APP: usize = 142;
const IDM_KEY_FORCE_QUIT: usize = 143;
const IDM_KEY_LOCK: usize = 144;
const IDM_KEY_INPUT_SOURCE: usize = 145;
const IDM_KEY_MISSION: usize = 146;
const IDM_SEND_FILES: usize = 150;
const IDM_FETCH: usize = 151;
const IDM_ABOUT: usize = 190;
const IDM_TRANSFER_LOG: usize = 191;

/// 읽기 스레드가 화면 스레드에 넘기는 것들.
#[derive(Default)]
struct Pending {
    dirty: Rect,
    events: Vec<ServerEvent>,
    closed: Option<String>,
    posted: bool,
}

struct Shared {
    pending: Mutex<Pending>,
    hwnd: isize,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Pending> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn notify(&self, mut p: MutexGuard<'_, Pending>) {
        if !p.posted {
            p.posted = true;
            drop(p);
            unsafe {
                PostMessageW(self.hwnd as HWND, WM_SERVER, 0, 0);
            }
        }
    }

    fn push(&self, ev: ServerEvent) {
        let mut p = self.lock();
        match ev {
            ServerEvent::Update(r) => p.dirty = p.dirty.union(&r),
            other => p.events.push(other),
        }
        self.notify(p);
    }

    fn close(&self, reason: String) {
        let mut p = self.lock();
        p.closed = Some(reason);
        self.notify(p);
    }
}

/// 빌림을 놓은 뒤 처리할 일.
enum Deferred {
    None,
    /// 창을 닫는다. 메시지가 있으면 먼저 보여 준다.
    Close(Option<String>),
    Fullscreen,
    About,
    Settings,
    Move(RECT),
    /// 안내 문구를 보여 준다.
    Notice(String),
    /// 보낼 파일을 고르는 창을 띄운다.
    PickFiles,
}

struct Session {
    hwnd: HWND,
    writer: Writer,
    fb: Arc<Mutex<Framebuffer>>,
    shared: Arc<Shared>,
    settings: Settings,
    /// 설정을 바로 저장하기 위한 사본(연결 목록 포함)과 파일 위치.
    config: Config,
    config_path: PathBuf,
    name: String,
    host_label: String,
    menu: HMENU,
    fit: bool,
    view_only: bool,
    clipboard_sync: bool,
    grab_keys: bool,
    grab: Option<SystemKeyGrab>,
    /// SSH로 Mac과 글자 클립보드를 주고받는 연결.
    clip: Option<ClipBridge>,
    /// 이번 세션에서 연결에 실패했다(다시 켜기 전에는 재시도하지 않는다).
    clip_failed: bool,
    fullscreen: bool,
    restore: WINDOWPLACEMENT,
    // 보기
    fb_w: usize,
    fb_h: usize,
    /// 원격 화면이 그려지는 위치·크기(클라이언트 좌표).
    view: Fit,
    /// 크기를 조절한 사본. 1:1이면 쓰지 않는다.
    back: Vec<u32>,
    direct: bool,
    scroll: (i32, i32),
    in_layout: bool,
    // 입력
    buttons: u8,
    pointer: (u16, u16),
    /// 눌린 키: 키 식별자 → 보낸 키심.
    pressed: HashMap<u32, u32>,
    wheel: (i32, i32),
    /// 마지막 마우스 위치(클라이언트 좌표). 한글 조합 창을 여기에 띄운다.
    mouse: (i32, i32),
    /// 입력기가 넘긴 UTF-16 상위 대리 문자(다음 단위를 기다림).
    high_surrogate: Option<u16>,
    // 커서
    shape: Option<CursorShape>,
    cursor: HCURSOR,
    cursor_for: (usize, usize),
    arrow: HCURSOR,
    // 클립보드
    last_remote_clip: String,
    last_sent_clip: String,
    /// 이 창이 Windows 클립보드를 마지막으로 바꿨을 때의 순번.
    /// 같은 순번의 변경 알림은 자기 자신이 만든 것이므로 원격으로 되돌려 보내지 않는다.
    own_clip_seq: u32,
    clip_pending: bool,
    /// 클립보드 읽기를 다시 시도한 횟수.
    clip_retries: u32,
    active: bool,
    closing: bool,
    // 파일 전송
    remote: Remote,
    password: String,
    transfer_busy: bool,
    /// 진행 중인 전송이 보내기인지(끝났을 때 알리는 방식이 다르다).
    transfer_is_upload: bool,
    /// 제목 표시줄에 덧붙이는 진행·결과 문구.
    status: Option<String>,
    /// "선택한 항목 가져오기"를 눌러 Mac이 경로를 보내오길 기다리는 중.
    fetch_pending: bool,
    /// 기다리는 동안 지난 타이머 횟수.
    fetch_ticks: u32,
}

fn lock_fb(fb: &Mutex<Framebuffer>) -> MutexGuard<'_, Framebuffer> {
    fb.lock().unwrap_or_else(|e| e.into_inner())
}

unsafe fn client_size(hwnd: HWND) -> (usize, usize) {
    let mut rc: RECT = zeroed();
    GetClientRect(hwnd, &mut rc);
    ((rc.right - rc.left).max(0) as usize, (rc.bottom - rc.top).max(0) as usize)
}

fn loword(v: usize) -> u32 {
    (v & 0xFFFF) as u32
}

fn hiword(v: usize) -> u32 {
    ((v >> 16) & 0xFFFF) as u32
}

fn point(lparam: LPARAM) -> (i32, i32) {
    (
        (lparam & 0xFFFF) as u16 as i16 as i32,
        ((lparam >> 16) & 0xFFFF) as u16 as i16 as i32,
    )
}

// ───────────────────────── 클립보드 ─────────────────────────

/// 비교·전송용으로 정리한 클립보드 텍스트: 줄 끝은 `\n`, 널 문자는 제거.
/// (서버가 끝에 널을 붙여 보내면 Windows 클립보드를 거치면서 잘려, 같은
/// 내용인데도 다르다고 판단하게 된다.)
fn clip_canonical(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n").replace('\0', "")
}

unsafe fn read_clipboard(hwnd: HWND) -> Option<String> {
    if OpenClipboard(hwnd) == 0 {
        return None;
    }
    let mut out = None;
    let handle = GetClipboardData(CF_UNICODETEXT);
    if !handle.is_null() {
        let p = GlobalLock(handle) as *const u16;
        if !p.is_null() {
            let units = GlobalSize(handle) / 2;
            let slice = std::slice::from_raw_parts(p, units.min(MAX_CLIPBOARD));
            let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
            out = Some(String::from_utf16_lossy(&slice[..end]));
            GlobalUnlock(handle);
        }
    }
    CloseClipboard();
    out
}

unsafe fn write_clipboard(hwnd: HWND, text: &str) -> bool {
    let units: Vec<u16> = text
        .replace("\r\n", "\n")
        .replace('\n', "\r\n")
        .encode_utf16()
        .take(MAX_CLIPBOARD)
        .chain(std::iter::once(0))
        .collect();
    if OpenClipboard(hwnd) == 0 {
        return false;
    }
    let mut ok = false;
    EmptyClipboard();
    let handle = GlobalAlloc(GMEM_MOVEABLE, units.len() * 2);
    if !handle.is_null() {
        let p = GlobalLock(handle) as *mut u16;
        if !p.is_null() {
            std::ptr::copy_nonoverlapping(units.as_ptr(), p, units.len());
            GlobalUnlock(handle);
            ok = !SetClipboardData(CF_UNICODETEXT, handle).is_null();
        }
        if !ok {
            GlobalFree(handle);
        }
    }
    CloseClipboard();
    ok
}

// ───────────────────────── 커서 ─────────────────────────

/// 원격 커서 모양으로 Windows 커서를 만든다. `num/den`은 화면 배율.
/// 보이는 픽셀이 없으면 널을 돌려준다.
unsafe fn make_cursor(shape: &CursorShape, num: usize, den: usize) -> HCURSOR {
    if shape.width == 0 || shape.height == 0 || num == 0 || den == 0 {
        return null_mut();
    }
    // 화면을 줄여 볼 때만 커서도 같이 줄인다.
    let (num, den) = if num < den { (num, den) } else { (1, 1) };
    let w = (shape.width * num / den).clamp(1, 256);
    let h = (shape.height * num / den).clamp(1, 256);
    let mut pixels = vec![0u32; w * h];
    let mut any = false;
    for y in 0..h {
        let sy0 = y * shape.height / h;
        let sy1 = ((y + 1) * shape.height / h).clamp(sy0 + 1, shape.height);
        for x in 0..w {
            let sx0 = x * shape.width / w;
            let sx1 = ((x + 1) * shape.width / w).clamp(sx0 + 1, shape.width);
            let (mut a, mut r, mut g, mut b, mut n) = (0u32, 0u32, 0u32, 0u32, 0u32);
            for sy in sy0..sy1 {
                for sx in sx0..sx1 {
                    let p = shape.pixels[sy * shape.width + sx];
                    n += 1;
                    if p >> 24 != 0 {
                        a += 1;
                        r += (p >> 16) & 0xFF;
                        g += (p >> 8) & 0xFF;
                        b += p & 0xFF;
                    }
                }
            }
            // 절반 이상이 보이는 픽셀이면 불투명으로 둔다.
            if a * 2 >= n && a > 0 {
                pixels[y * w + x] = 0xFF00_0000 | (r / a) << 16 | (g / a) << 8 | (b / a);
                any = true;
            }
        }
    }
    if !any {
        return null_mut();
    }
    let mut bmi: BITMAPINFO = zeroed();
    bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = w as i32;
    bmi.bmiHeader.biHeight = -(h as i32);
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    let mut bits: *mut core::ffi::c_void = null_mut();
    let color = CreateDIBSection(null_mut(), &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if color.is_null() || bits.is_null() {
        return null_mut();
    }
    std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u32, w * h);
    // AND 마스크: 1 = 투명. 행은 16비트 단위로 정렬한다.
    let row = (w + 15) / 16 * 2;
    let mut mask_bits = vec![0xFFu8; row * h];
    for y in 0..h {
        for x in 0..w {
            if pixels[y * w + x] != 0 {
                mask_bits[y * row + x / 8] &= !(0x80u8 >> (x % 8));
            }
        }
    }
    let mask = CreateBitmap(w as i32, h as i32, 1, 1, mask_bits.as_ptr() as *const _);
    let info = ICONINFO {
        fIcon: 0,
        xHotspot: (shape.hot_x * num / den).min(w - 1) as u32,
        yHotspot: (shape.hot_y * num / den).min(h - 1) as u32,
        hbmMask: mask,
        hbmColor: color,
    };
    let cursor = CreateIconIndirect(&info);
    DeleteObject(color);
    DeleteObject(mask);
    cursor
}

impl Session {
    // ───────────── 보기 ─────────────

    unsafe fn set_scrollbar(&self, bar: SCROLLBAR_CONSTANTS, content: usize, page: usize, pos: i32) {
        let si = SCROLLINFO {
            cbSize: size_of::<SCROLLINFO>() as u32,
            fMask: SIF_RANGE | SIF_PAGE | SIF_POS,
            nMin: 0,
            nMax: content.saturating_sub(1) as i32,
            nPage: page as u32,
            nPos: pos,
            nTrackPos: 0,
        };
        SetScrollInfo(self.hwnd, bar, &si, 1);
    }

    /// 창 크기·원격 화면 크기·보기 방식에 맞춰 배치를 다시 계산한다.
    unsafe fn relayout(&mut self) {
        if self.in_layout || self.hwnd.is_null() {
            return;
        }
        self.in_layout = true;
        let (fw, fh) = {
            let fb = lock_fb(&self.fb);
            (fb.width, fb.height)
        };
        self.fb_w = fw;
        self.fb_h = fh;
        // 스크롤 막대가 생기거나 사라지면 클라이언트 크기가 바뀌므로 안정될 때까지 반복한다.
        for _ in 0..3 {
            let (cw, ch) = client_size(self.hwnd);
            if self.fit {
                ShowScrollBar(self.hwnd, SB_BOTH, 0);
                self.scroll = (0, 0);
                self.view = scale::fit(fw, fh, cw, ch);
            } else {
                let max_x = fw.saturating_sub(cw) as i32;
                let max_y = fh.saturating_sub(ch) as i32;
                self.scroll = (self.scroll.0.clamp(0, max_x), self.scroll.1.clamp(0, max_y));
                self.set_scrollbar(SB_HORZ, fw, cw, self.scroll.0);
                self.set_scrollbar(SB_VERT, fh, ch, self.scroll.1);
                self.view = Fit {
                    width: fw,
                    height: fh,
                    off_x: if fw < cw { ((cw - fw) / 2) as i32 } else { -self.scroll.0 },
                    off_y: if fh < ch { ((ch - fh) / 2) as i32 } else { -self.scroll.1 },
                };
            }
            if client_size(self.hwnd) == (cw, ch) {
                break;
            }
        }
        self.direct = self.view.width == fw && self.view.height == fh;
        if self.direct {
            self.back = Vec::new();
        } else {
            let (vw, vh) = (self.view.width, self.view.height);
            self.back.clear();
            self.back.resize(vw * vh, 0);
            let fb = lock_fb(&self.fb);
            if fb.width == fw && fb.height == fh {
                scale::resample(&fb.data, fw, fh, &mut self.back, vw, vh, &Rect::new(0, 0, vw, vh));
            }
        }
        self.in_layout = false;
        self.refresh_cursor();
        InvalidateRect(self.hwnd, null(), 0);
    }

    /// 원격 화면의 `r` 영역이 바뀌었다.
    unsafe fn update(&mut self, r: Rect) {
        if r.is_empty() {
            return;
        }
        let dest = if self.direct {
            let fb = lock_fb(&self.fb);
            if fb.width != self.fb_w || fb.height != self.fb_h {
                drop(fb);
                self.relayout();
                return;
            }
            r
        } else {
            let (vw, vh) = (self.view.width, self.view.height);
            let fb = lock_fb(&self.fb);
            if fb.width != self.fb_w || fb.height != self.fb_h {
                drop(fb);
                self.relayout();
                return;
            }
            let d = scale::map_rect(&r, self.fb_w, self.fb_h, vw, vh);
            scale::resample(&fb.data, self.fb_w, self.fb_h, &mut self.back, vw, vh, &d);
            d
        };
        let rc = RECT {
            left: self.view.off_x + dest.x as i32,
            top: self.view.off_y + dest.y as i32,
            right: self.view.off_x + (dest.x + dest.w) as i32,
            bottom: self.view.off_y + (dest.y + dest.h) as i32,
        };
        InvalidateRect(self.hwnd, &rc, 0);
    }

    unsafe fn paint(&mut self) {
        let mut ps: PAINTSTRUCT = zeroed();
        let hdc = BeginPaint(self.hwnd, &mut ps);
        self.draw(hdc, ps.rcPaint);
        EndPaint(self.hwnd, &ps);
    }

    /// 클라이언트 영역의 `rc` 부분을 `hdc`에 그린다.
    unsafe fn draw(&self, hdc: HDC, rc: RECT) {
        let img = RECT {
            left: self.view.off_x,
            top: self.view.off_y,
            right: self.view.off_x + self.view.width as i32,
            bottom: self.view.off_y + self.view.height as i32,
        };
        let black = GetStockObject(BLACK_BRUSH) as HBRUSH;
        let mid_top = rc.top.max(img.top);
        let mid_bottom = rc.bottom.min(img.bottom);
        let bars = [
            RECT { left: rc.left, top: rc.top, right: rc.right, bottom: rc.bottom.min(img.top) },
            RECT { left: rc.left, top: rc.top.max(img.bottom), right: rc.right, bottom: rc.bottom },
            RECT { left: rc.left, top: mid_top, right: rc.right.min(img.left), bottom: mid_bottom },
            RECT { left: rc.left.max(img.right), top: mid_top, right: rc.right, bottom: mid_bottom },
        ];
        for bar in &bars {
            if bar.left < bar.right && bar.top < bar.bottom {
                FillRect(hdc, bar, black);
            }
        }
        let x0 = rc.left.max(img.left);
        let y0 = rc.top.max(img.top);
        let x1 = rc.right.min(img.right);
        let y1 = rc.bottom.min(img.bottom);
        if x0 < x1 && y0 < y1 {
            let sx = (x0 - img.left) as usize;
            let sy = (y0 - img.top) as usize;
            let (w, h) = ((x1 - x0) as u32, (y1 - y0) as u32);
            let draw = |data: &[u32], stride: usize| {
                let mut bmi: BITMAPINFO = zeroed();
                bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
                bmi.bmiHeader.biWidth = stride as i32;
                bmi.bmiHeader.biHeight = -(h as i32);
                bmi.bmiHeader.biPlanes = 1;
                bmi.bmiHeader.biBitCount = 32;
                // 그릴 첫 행부터 넘겨, 위아래 뒤집힘에 따른 원본 좌표 문제를 피한다.
                let rows = &data[sy * stride..];
                SetDIBitsToDevice(
                    hdc,
                    x0,
                    y0,
                    w,
                    h,
                    sx as i32,
                    0,
                    0,
                    h,
                    rows.as_ptr() as *const _,
                    &bmi,
                    DIB_RGB_COLORS,
                );
            };
            if self.direct {
                let fb = lock_fb(&self.fb);
                if fb.width == self.fb_w && fb.height == self.fb_h {
                    draw(&fb.data, fb.width);
                } else {
                    FillRect(hdc, &RECT { left: x0, top: y0, right: x1, bottom: y1 }, black);
                }
            } else {
                draw(&self.back, self.view.width);
            }
        }
    }

    unsafe fn on_scroll(&mut self, horizontal: bool, wparam: WPARAM) {
        let bar = if horizontal { SB_HORZ } else { SB_VERT };
        let mut si: SCROLLINFO = zeroed();
        si.cbSize = size_of::<SCROLLINFO>() as u32;
        si.fMask = SIF_ALL;
        GetScrollInfo(self.hwnd, bar, &mut si);
        let page = (si.nPage as i32).max(1);
        let pos = match loword(wparam) as i32 {
            0 => si.nPos - 48,
            1 => si.nPos + 48,
            2 => si.nPos - page,
            3 => si.nPos + page,
            4 | 5 => si.nTrackPos,
            6 => 0,
            7 => si.nMax,
            _ => si.nPos,
        };
        if horizontal {
            self.scroll.0 = pos;
        } else {
            self.scroll.1 = pos;
        }
        self.relayout();
    }

    // ───────────── 커서 ─────────────

    unsafe fn refresh_cursor(&mut self) {
        let key = (self.view.width, self.fb_w);
        if !self.cursor.is_null() && self.cursor_for == key {
            return;
        }
        let old = self.cursor;
        self.cursor = match &self.shape {
            Some(shape) => make_cursor(shape, self.view.width, self.fb_w),
            None => null_mut(),
        };
        self.cursor_for = key;
        if !old.is_null() {
            DestroyIcon(old);
        }
    }

    unsafe fn set_shape(&mut self, shape: CursorShape) {
        self.shape = Some(shape);
        if !self.cursor.is_null() {
            DestroyIcon(self.cursor);
            self.cursor = null_mut();
        }
        self.refresh_cursor();
        // 마우스가 창 위에 있으면 바로 반영한다.
        let mut pt: POINT = zeroed();
        GetCursorPos(&mut pt);
        if WindowFromPoint(pt) == self.hwnd {
            PostMessageW(self.hwnd, WM_SETCURSOR, self.hwnd as usize, HTCLIENT as isize);
        }
    }

    // ───────────── 마우스 ─────────────

    fn remote_point(&self, x: i32, y: i32) -> (u16, u16) {
        if self.view.width == 0 || self.view.height == 0 || self.fb_w == 0 || self.fb_h == 0 {
            return (0, 0);
        }
        let ix = (x - self.view.off_x).clamp(0, self.view.width as i32 - 1) as usize;
        let iy = (y - self.view.off_y).clamp(0, self.view.height as i32 - 1) as usize;
        let rx = (ix * self.fb_w / self.view.width).min(self.fb_w - 1);
        let ry = (iy * self.fb_h / self.view.height).min(self.fb_h - 1);
        (rx as u16, ry as u16)
    }

    fn send_pointer(&mut self) {
        if !self.view_only {
            let _ = self.writer.pointer(self.buttons, self.pointer.0, self.pointer.1);
        }
    }

    unsafe fn on_mouse(&mut self, msg: u32, lparam: LPARAM) {
        if self.view_only {
            return;
        }
        let (x, y) = point(lparam);
        self.mouse = (x, y);
        self.pointer = self.remote_point(x, y);
        let (bit, down) = match msg {
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => (1u8, true),
            WM_LBUTTONUP => (1, false),
            WM_MBUTTONDOWN | WM_MBUTTONDBLCLK => (2, true),
            WM_MBUTTONUP => (2, false),
            WM_RBUTTONDOWN | WM_RBUTTONDBLCLK => (4, true),
            WM_RBUTTONUP => (4, false),
            _ => (0, false),
        };
        if bit != 0 {
            if down {
                if self.buttons == 0 {
                    SetCapture(self.hwnd);
                }
                self.buttons |= bit;
            } else {
                self.buttons &= !bit;
                if self.buttons == 0 {
                    ReleaseCapture();
                }
            }
        }
        self.send_pointer();
    }

    fn on_wheel(&mut self, horizontal: bool, delta: i32) {
        if self.view_only {
            return;
        }
        // 휠 한 칸(델타 120)을 설정한 횟수만큼의 스크롤로 바꾼다. 나머지는 모아 두므로
        // 터치패드나 고해상도 휠의 작은 델타도 그만큼 비례해서 움직인다.
        let speed = self.settings.wheel_steps();
        let acc = if horizontal { &mut self.wheel.1 } else { &mut self.wheel.0 };
        // 방향이 바뀌면 반대쪽으로 모아 둔 나머지는 버린다.
        if (*acc > 0) != (delta > 0) {
            *acc = 0;
        }
        *acc += delta * speed;
        let steps = *acc / 120;
        *acc -= steps * 120;
        // 버튼 4/5 = 위/아래, 6/7 = 왼쪽/오른쪽.
        let bit: u8 = match (horizontal, steps > 0) {
            (false, true) => 1 << 3,
            (false, false) => 1 << 4,
            (true, false) => 1 << 5,
            (true, true) => 1 << 6,
        };
        for _ in 0..steps.unsigned_abs().min(100) {
            let _ = self.writer.pointer(self.buttons | bit, self.pointer.0, self.pointer.1);
            let _ = self.writer.pointer(self.buttons, self.pointer.0, self.pointer.1);
        }
    }

    // ───────────── 키보드 ─────────────

    /// Mac의 Command·Option·Control로 보낸 키가 지금 눌려 있는지.
    fn shortcut_modifier_held(&self) -> bool {
        let mac = self.settings.mac_modifiers();
        self.pressed.values().any(|&sym| {
            sym == mac.command
                || sym == mac.option
                || sym == keysym::CONTROL_L
                || sym == keysym::CONTROL_R
        })
    }

    fn release_all_keys(&mut self) {
        for (_, sym) in self.pressed.drain() {
            let _ = self.writer.key(false, sym);
        }
    }

    fn send_combo(&mut self, keys: &[u32]) {
        if self.view_only {
            return;
        }
        self.release_all_keys();
        for &k in keys {
            let _ = self.writer.key(true, k);
        }
        for &k in keys.iter().rev() {
            let _ = self.writer.key(false, k);
        }
    }

    /// 키 하나를 처리한다. 전체 화면 전환 단축키면 `Deferred::Fullscreen`.
    fn on_key(&mut self, vk_code: u32, scan: u32, extended: bool, down: bool, repeat: bool) -> Deferred {
        if self.view_only {
            return Deferred::None;
        }
        // Ctrl+Alt+Enter: 전체 화면 전환(원격으로 보내지 않는다).
        if vk_code == vk::RETURN && keyboard::is_down(vk::CONTROL) && keyboard::is_down(vk::MENU) {
            if down && !repeat {
                self.release_all_keys();
                return Deferred::Fullscreen;
            }
            return Deferred::None;
        }
        let id = if scan != 0 {
            scan | (extended as u32) << 8
        } else {
            0x1_0000 | vk_code
        };
        if !down {
            if let Some(sym) = self.pressed.remove(&id) {
                let _ = self.writer.key(false, sym);
            }
            return Deferred::None;
        }
        let side = keyboard::resolve_side(vk_code, scan, extended);
        let layout = self.settings.modifier_layout();
        let mac = self.settings.mac_modifiers();
        let sym = if let Some(m) = modifier_keysym(side, layout, mac) {
            // 이미 눌린 수정 키는 다시 보내지 않는다. 가로챈 Win 키는 누르고 있는 동안
            // 자동 반복이 "반복 아님"으로 들어오므로 반복 표시만 믿으면 안 된다.
            // (Mac은 수정 키의 연속 누름을 "두 번 누르기" 단축키로 받아들일 수 있다.)
            if self.pressed.contains_key(&id) {
                return Deferred::None;
            }
            m
        } else {
            match vk_code {
                vk::HANGUL => {
                    // 로컬 조합 방식에서는 한/영 키를 Windows 입력기가 처리한다.
                    if !self.settings.local_ime && self.settings.hangul_switches_input && !repeat {
                        // Mac의 기본 입력 소스 전환 단축키.
                        self.send_combo(&[keysym::CONTROL_L, keysym::SPACE]);
                    }
                    return Deferred::None;
                }
                // CapsLock은 로컬 상태로 대소문자를 정하므로 보내지 않는다.
                vk::HANJA | vk::CAPITAL | vk::PROCESSKEY => return Deferred::None,
                _ => {}
            }
            match special_keysym(vk_code, extended).or_else(|| keyboard::char_key(vk_code, scan)) {
                Some(s) => s,
                None => return Deferred::None,
            }
        };
        // 같은 키가 다른 키심으로 눌려 있었다면(Shift 상태 변화 등) 먼저 뗀다.
        if let Some(old) = self.pressed.insert(id, sym) {
            if old != sym {
                let _ = self.writer.key(false, old);
            }
        }
        let _ = self.writer.key(true, sym);
        Deferred::None
    }

    fn type_text(&mut self, text: &str) {
        if self.view_only {
            return;
        }
        self.release_all_keys();
        for c in text.chars().filter(|c| *c != '\r').take(MAX_TYPED) {
            let sym = match c {
                '\n' => Some(keysym::RETURN),
                '\t' => Some(keysym::TAB),
                c => char_keysym(c),
            };
            if let Some(sym) = sym {
                let _ = self.writer.key(true, sym);
                let _ = self.writer.key(false, sym);
            }
        }
    }

    /// Windows 입력기가 완성한 글자(UTF-16 단위 하나)를 원격으로 보낸다.
    fn on_ime_char(&mut self, unit: u16) {
        if self.view_only {
            return;
        }
        let c = match unit {
            0xD800..=0xDBFF => {
                self.high_surrogate = Some(unit);
                return;
            }
            0xDC00..=0xDFFF => match self.high_surrogate.take() {
                Some(high) => char::from_u32(
                    0x1_0000 + ((high as u32 - 0xD800) << 10) + (unit as u32 - 0xDC00),
                ),
                None => None,
            },
            _ => {
                self.high_surrogate = None;
                char::from_u32(unit as u32)
            }
        };
        let sym = match c {
            Some('\r') | Some('\n') => Some(keysym::RETURN),
            Some('\t') => Some(keysym::TAB),
            Some(c) => char_keysym(c),
            None => None,
        };
        let Some(sym) = sym else { return };
        // 쌍자음 뒤처럼 Shift를 누른 채 앞 글자가 완성되는 경우가 있다.
        // 완성된 글자에 Shift가 겹치지 않도록 잠깐 뗐다가 다시 누른다.
        let shifts: Vec<u32> = self
            .pressed
            .values()
            .copied()
            .filter(|s| *s == keysym::SHIFT_L || *s == keysym::SHIFT_R)
            .collect();
        for s in &shifts {
            let _ = self.writer.key(false, *s);
        }
        let _ = self.writer.key(true, sym);
        let _ = self.writer.key(false, sym);
        for s in &shifts {
            let _ = self.writer.key(true, *s);
        }
    }

    /// 조합 중인 글자를 보여 주는 입력기 창을 마우스 위치 근처에 둔다.
    unsafe fn place_composition_window(&self) {
        let himc = ImmGetContext(self.hwnd);
        if himc.is_null() {
            return;
        }
        let form = COMPOSITIONFORM {
            dwStyle: 2, // CFS_POINT
            ptCurrentPos: POINT { x: self.mouse.0 + 12, y: self.mouse.1 + 16 },
            rcArea: zeroed(),
        };
        ImmSetCompositionWindow(himc, &form);
        ImmReleaseContext(self.hwnd, himc);
    }

    // ───────────── 클립보드 ─────────────

    unsafe fn send_clipboard(&mut self, force: bool) {
        self.clip_pending = false;
        if self.view_only {
            return;
        }
        // 원격에서 받아 방금 넣은 내용이면 되돌려 보내지 않는다.
        if !force && self.own_clip_seq != 0 && GetClipboardSequenceNumber() == self.own_clip_seq {
            return;
        }
        let Some(text) = read_clipboard(self.hwnd) else {
            // 복사한 프로그램이 아직 클립보드를 잡고 있을 수 있다. 잠시 뒤 다시 읽는다.
            if self.clip_retries < 8 {
                self.clip_retries += 1;
                self.clip_pending = true;
                SetTimer(self.hwnd, TIMER_CLIP_RETRY, 120, None);
            }
            return;
        };
        self.clip_retries = 0;
        let normalized = clip_canonical(&text);
        if !force && (normalized == self.last_remote_clip || normalized == self.last_sent_clip) {
            return;
        }
        // Mac은 SSH 연결로 받는다. 표준 VNC 방식도 함께 보내 다른 서버에서도 동작하게 한다.
        if let Some(bridge) = &self.clip {
            bridge.send(&normalized);
        }
        let _ = self.writer.cut_text(&normalized);
        self.last_sent_clip = normalized;
    }

    /// 설정과 연결 방식에 맞춰 SSH 클립보드 연결을 시작하거나 끊는다.
    unsafe fn apply_clip_bridge(&mut self) {
        let want = self.clipboard_sync && !self.remote.user.is_empty();
        if !want {
            self.clip = None;
            return;
        }
        if self.clip.is_some() || self.clip_failed {
            return;
        }
        let shared = self.shared.clone();
        let hwnd = self.hwnd as isize;
        let started = ClipBridge::start(
            &self.remote,
            &self.password,
            Box::new(move |text| shared.push(ServerEvent::CutText(text))),
            Box::new(move |reason| {
                let raw = Box::into_raw(Box::new(reason));
                if unsafe { PostMessageW(hwnd as HWND, WM_CLIP_DOWN, 0, raw as LPARAM) } == 0 {
                    drop(unsafe { Box::from_raw(raw) });
                }
            }),
        );
        match started {
            Ok(bridge) => self.clip = Some(bridge),
            Err(e) => {
                self.clip_failed = true;
                files::log(&format!("클립보드 연결을 시작하지 못함: {}", e.replace('\n', " / ")));
            }
        }
    }

    unsafe fn on_local_clipboard_changed(&mut self) {
        if !self.clipboard_sync {
            return;
        }
        if self.active {
            self.send_clipboard(false);
        } else {
            self.clip_pending = true;
        }
    }

    // ───────────── 상태 표시 ─────────────

    unsafe fn update_title(&self) {
        let mut title = format!("{} — {}", self.name, super::titled());
        if self.view_only {
            title.push_str(" [관찰 모드]");
        }
        if let Some(status) = &self.status {
            title.push_str("  ·  ");
            title.push_str(status);
        }
        let w = wide(&title);
        SetWindowTextW(self.hwnd, w.as_ptr());
    }

    unsafe fn update_menu(&self) {
        let check = |id: usize, on: bool| {
            CheckMenuItem(self.menu, id as u32, MF_BYCOMMAND | if on { MF_CHECKED } else { MF_UNCHECKED });
        };
        let enable = |id: usize, on: bool| {
            EnableMenuItem(self.menu, id as u32, MF_BYCOMMAND | if on { MF_ENABLED } else { MF_GRAYED });
        };
        check(IDM_FIT, self.fit);
        check(IDM_ACTUAL, !self.fit);
        check(IDM_FULLSCREEN, self.fullscreen);
        check(IDM_CONTROL, !self.view_only);
        check(IDM_OBSERVE, self.view_only);
        check(IDM_GRAB, self.grab_keys);
        check(IDM_CLIP_SYNC, self.clipboard_sync);
        for id in [
            IDM_SEND_CLIP,
            IDM_TYPE_CLIP,
            IDM_KEY_SPOTLIGHT,
            IDM_KEY_SWITCH_APP,
            IDM_KEY_QUIT_APP,
            IDM_KEY_FORCE_QUIT,
            IDM_KEY_LOCK,
            IDM_KEY_INPUT_SOURCE,
            IDM_KEY_MISSION,
            IDM_SEND_FILES,
            IDM_FETCH,
        ] {
            enable(id, !self.view_only);
        }
        DrawMenuBar(self.hwnd);
    }

    unsafe fn apply_grab(&mut self) {
        let want = self.grab_keys && !self.view_only;
        if want && self.grab.is_none() {
            self.grab = SystemKeyGrab::install(self.hwnd);
        } else if !want {
            self.grab = None;
        }
    }

    unsafe fn on_command(&mut self, id: usize) -> Deferred {
        let mac = self.settings.mac_modifiers();
        let (cmd, opt, ctrl) = (mac.command, mac.option, keysym::CONTROL_L);
        match id {
            IDM_DISCONNECT => return Deferred::Close(None),
            IDM_SETTINGS => return Deferred::Settings,
            IDM_FIT | IDM_ACTUAL => {
                self.fit = id == IDM_FIT;
                self.scroll = (0, 0);
                self.relayout();
            }
            IDM_FULLSCREEN => return Deferred::Fullscreen,
            IDM_CONTROL | IDM_OBSERVE => {
                self.release_all_keys();
                self.view_only = id == IDM_OBSERVE;
                if self.view_only && self.buttons != 0 {
                    self.buttons = 0;
                    ReleaseCapture();
                }
                self.apply_grab();
                self.update_title();
            }
            IDM_GRAB => {
                self.grab_keys = !self.grab_keys;
                self.apply_grab();
            }
            IDM_SEND_CLIP => self.send_clipboard(true),
            IDM_TYPE_CLIP => {
                if let Some(text) = read_clipboard(self.hwnd) {
                    self.type_text(&text);
                }
            }
            IDM_CLIP_SYNC => {
                self.clipboard_sync = !self.clipboard_sync;
                self.clip_failed = false;
                self.apply_clip_bridge();
                if self.clipboard_sync {
                    self.send_clipboard(false);
                }
            }
            IDM_KEY_SPOTLIGHT => self.send_combo(&[cmd, keysym::SPACE]),
            IDM_KEY_SWITCH_APP => self.send_combo(&[cmd, keysym::TAB]),
            IDM_KEY_QUIT_APP => self.send_combo(&[cmd, 'q' as u32]),
            IDM_KEY_FORCE_QUIT => self.send_combo(&[cmd, opt, keysym::ESCAPE]),
            IDM_KEY_LOCK => self.send_combo(&[ctrl, cmd, 'q' as u32]),
            IDM_KEY_INPUT_SOURCE => self.send_combo(&[ctrl, keysym::SPACE]),
            IDM_KEY_MISSION => self.send_combo(&[ctrl, keysym::UP]),
            IDM_SEND_FILES => {
                return match self.transfer_ready() {
                    Ok(()) => Deferred::PickFiles,
                    Err(m) => Deferred::Notice(m),
                }
            }
            IDM_FETCH => return self.begin_fetch(),
            IDM_TRANSFER_LOG => {
                let path = files::log_path();
                if !path.is_file() {
                    return Deferred::Notice("파일 전송 기록이 아직 없습니다.".into());
                }
                let file = wide(&path.to_string_lossy());
                let verb = wide("open");
                ShellExecuteW(self.hwnd, verb.as_ptr(), file.as_ptr(), null(), null(), SW_SHOWNORMAL);
            }
            IDM_ABOUT => return Deferred::About,
            _ => {}
        }
        self.update_menu();
        Deferred::None
    }

    /// 세션 중에 메뉴로 바꾼 값까지 반영한 현재 설정.
    fn current_settings(&self) -> Settings {
        let mut s = self.settings.clone();
        s.fit_to_window = self.fit;
        s.clipboard_sync = self.clipboard_sync;
        s.grab_system_keys = self.grab_keys;
        s
    }

    /// 설정 창에서 바꾼 값을 적용하고 저장한다. 다시 연결해야 반영되는 항목이
    /// 바뀌었으면 true.
    unsafe fn apply_settings(&mut self, new: Settings) -> bool {
        let needs_reconnect = new.quality != self.settings.quality
            || new.encodings != self.settings.encodings
            || new.remote_cursor != self.settings.remote_cursor;
        if new.local_ime != self.settings.local_ime {
            if new.local_ime {
                // 떼어 냈던 기본 입력기를 다시 붙인다.
                ImmAssociateContextEx(self.hwnd, null_mut(), 0x10);
            } else {
                ImmAssociateContext(self.hwnd, null_mut());
            }
        }
        self.fit = new.fit_to_window;
        self.clipboard_sync = new.clipboard_sync;
        self.grab_keys = new.grab_system_keys;
        self.wheel = (0, 0);
        self.config.settings = new.clone();
        self.settings = new;
        let _ = self.config.save(&self.config_path);
        self.apply_grab();
        self.clip_failed = false;
        self.apply_clip_bridge();
        self.update_menu();
        self.relayout();
        needs_reconnect
    }

    // ───────────── 서버 이벤트 ─────────────

    unsafe fn on_server(&mut self) -> Deferred {
        let (dirty, events, closed) = {
            let mut p = self.shared.lock();
            p.posted = false;
            (
                std::mem::take(&mut p.dirty),
                std::mem::take(&mut p.events),
                p.closed.take(),
            )
        };
        let mut deferred = Deferred::None;
        for ev in events {
            match ev {
                ServerEvent::Resize { .. } => self.relayout(),
                ServerEvent::Cursor(shape) => self.set_shape(shape),
                ServerEvent::CutText(text) => {
                    if self.fetch_pending {
                        // "선택한 항목 가져오기"로 요청한 경로가 도착했다.
                        self.fetch_pending = false;
                        KillTimer(self.hwnd, TIMER_FETCH);
                        self.status = None;
                        self.update_title();
                        let paths = parse_remote_paths(&text);
                        deferred = if paths.is_empty() {
                            Deferred::Notice(
                                "가져올 항목을 찾지 못했습니다.\nMac의 Finder에서 파일이나 폴더를 선택한 뒤 다시 시도하세요.".into(),
                            )
                        } else {
                            self.start_transfer(Job::Download(paths))
                        };
                    }
                    if self.clipboard_sync {
                        let normalized = clip_canonical(&text);
                        // 방금 이쪽에서 보낸 글이 Mac을 돌아 다시 온 것이면 건드리지 않는다.
                        if normalized != self.last_remote_clip
                            && normalized != self.last_sent_clip
                            && write_clipboard(self.hwnd, &normalized)
                        {
                            self.own_clip_seq = GetClipboardSequenceNumber();
                            self.last_remote_clip = normalized;
                        }
                    }
                }
                ServerEvent::Bell | ServerEvent::Update(_) => {}
            }
        }
        self.update(dirty);
        match closed {
            Some(reason) if !self.closing => {
                self.closing = true;
                Deferred::Close(Some(format!("연결이 끊어졌습니다.\n\n{reason}")))
            }
            _ => deferred,
        }
    }

    // ───────────── 파일 전송 ─────────────

    /// 지금 파일을 보내거나 받을 수 있는지. 안 되면 이유를 돌려준다.
    fn transfer_ready(&self) -> Result<(), String> {
        if self.view_only {
            return Err("관찰 모드에서는 파일을 주고받을 수 없습니다.".into());
        }
        if self.remote.user.is_empty() {
            return Err("파일 전송은 Mac 계정(사용자 이름과 암호)으로 연결했을 때 쓸 수 있습니다.\nVNC 암호만으로 연결했다면 연결 창에서 사용자 이름과 암호를 넣어 다시 연결하세요.".into());
        }
        if self.transfer_busy {
            return Err("이전 파일 전송이 아직 끝나지 않았습니다.".into());
        }
        Ok(())
    }

    unsafe fn start_transfer(&mut self, job: Job) -> Deferred {
        if let Err(m) = self.transfer_ready() {
            return Deferred::Notice(m);
        }
        let count = match &job {
            Job::Upload(v) | Job::Download(v) => v.len(),
            Job::DownloadFromClipboard => 1,
        };
        if count == 0 {
            return Deferred::None;
        }
        self.transfer_busy = true;
        self.transfer_is_upload = matches!(job, Job::Upload(_));
        KillTimer(self.hwnd, TIMER_STATUS);
        self.status = Some(match &job {
            Job::Upload(_) => format!("Mac으로 {count}개 항목 보내는 중…"),
            Job::Download(_) => format!("Mac에서 {count}개 항목 받는 중…"),
            Job::DownloadFromClipboard => "Mac에서 선택한 항목 받는 중…".to_string(),
        });
        self.update_title();
        let request = files::Request {
            remote: self.remote.clone(),
            password: self.password.clone(),
            job,
            upload_dir: self.settings.upload_folder.clone(),
            keep_dates: self.settings.download_keep_dates,
        };
        let hwnd = self.hwnd as isize;
        thread::spawn(move || {
            let raw = Box::into_raw(Box::new(files::run(&request)));
            // 창이 이미 닫혔다면 결과를 직접 정리한다.
            if unsafe { PostMessageW(hwnd as HWND, WM_FILES_DONE, 0, raw as LPARAM) } == 0 {
                drop(unsafe { Box::from_raw(raw) });
            }
        });
        Deferred::None
    }

    unsafe fn on_files_done(&mut self, result: Result<String, String>) -> Deferred {
        self.transfer_busy = false;
        match result {
            Ok(summary) => {
                self.status = Some(summary.clone());
                self.update_title();
                SetTimer(self.hwnd, TIMER_STATUS, 30_000, None);
                if self.transfer_is_upload {
                    // 받은 쪽은 탐색기가 열려 바로 보이지만, 보낸 쪽은 Mac의 폴더라
                    // 눈에 띄지 않으므로 끝났다고 알려 준다.
                    Deferred::Notice(format!("{summary}."))
                } else {
                    Deferred::None
                }
            }
            Err(message) => {
                self.status = None;
                self.update_title();
                Deferred::Notice(format!(
                    "파일을 전송하지 못했습니다.\n\n{message}\n\n자세한 기록: 메뉴 [도움말] → [파일 전송 기록 열기]"
                ))
            }
        }
    }

    /// Mac의 Finder에서 선택한 항목을 가져온다. Finder의 "경로 이름 복사"
    /// 단축키(Option+Command+C)를 보내고, 클립보드로 돌아오는 경로를 기다린다.
    unsafe fn begin_fetch(&mut self) -> Deferred {
        if let Err(m) = self.transfer_ready() {
            return Deferred::Notice(m);
        }
        let mac = self.settings.mac_modifiers();
        self.fetch_pending = true;
        self.fetch_ticks = 0;
        self.send_combo(&[mac.option, mac.command, 'c' as u32]);
        SetTimer(self.hwnd, TIMER_FETCH, 250, None);
        KillTimer(self.hwnd, TIMER_STATUS);
        self.status = Some("Mac에서 선택한 항목 확인 중…".into());
        self.update_title();
        Deferred::None
    }

    unsafe fn on_timer(&mut self, id: usize) -> Deferred {
        match id {
            TIMER_STATUS => {
                KillTimer(self.hwnd, id);
                if !self.transfer_busy && !self.fetch_pending {
                    self.status = None;
                    self.update_title();
                }
                Deferred::None
            }
            TIMER_CLIP_RETRY => {
                KillTimer(self.hwnd, id);
                if self.clip_pending && self.clipboard_sync && self.active {
                    self.send_clipboard(false);
                }
                Deferred::None
            }
            TIMER_FETCH => {
                if !self.fetch_pending {
                    KillTimer(self.hwnd, id);
                    return Deferred::None;
                }
                self.fetch_ticks += 1;
                if self.fetch_ticks < 10 {
                    // 서버가 입력이 있을 때에야 클립보드를 보내는 경우에 대비해
                    // 포인터 위치를 다시 알린다(움직이지는 않는다).
                    let _ = self.writer.pointer(self.buttons, self.pointer.0, self.pointer.1);
                    return Deferred::None;
                }
                // 화면 공유 쪽으로는 경로가 오지 않았다. 복사 자체는 됐을 수 있으므로
                // SSH로 Mac 클립보드를 직접 읽어서 받는다.
                KillTimer(self.hwnd, id);
                self.fetch_pending = false;
                self.start_transfer(Job::DownloadFromClipboard)
            }
            _ => {
                KillTimer(self.hwnd, id);
                Deferred::None
            }
        }
    }

    unsafe fn on_drop(&mut self, hdrop: HDROP) -> Deferred {
        let count = DragQueryFileW(hdrop, u32::MAX, null_mut(), 0);
        let mut paths = Vec::new();
        for i in 0..count {
            let len = DragQueryFileW(hdrop, i, null_mut(), 0) as usize;
            let mut buf = vec![0u16; len + 1];
            DragQueryFileW(hdrop, i, buf.as_mut_ptr(), buf.len() as u32);
            paths.push(from_wide(&buf));
        }
        DragFinish(hdrop);
        self.start_transfer(Job::Upload(paths))
    }

    unsafe fn handle(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> (Option<LRESULT>, Deferred) {
        let handled = (Some(0), Deferred::None);
        match msg {
            WM_SERVER => (Some(0), self.on_server()),
            WM_PAINT => {
                self.paint();
                handled
            }
            WM_PRINTCLIENT => {
                let mut rc: RECT = zeroed();
                GetClientRect(self.hwnd, &mut rc);
                self.draw(wparam as HDC, rc);
                handled
            }
            WM_ERASEBKGND => (Some(1), Deferred::None),
            WM_SIZE => {
                if wparam as u32 != SIZE_MINIMIZED {
                    self.relayout();
                }
                handled
            }
            WM_HSCROLL | WM_VSCROLL => {
                self.on_scroll(msg == WM_HSCROLL, wparam);
                handled
            }
            WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK | WM_RBUTTONDOWN
            | WM_RBUTTONUP | WM_RBUTTONDBLCLK | WM_MBUTTONDOWN | WM_MBUTTONUP | WM_MBUTTONDBLCLK => {
                self.on_mouse(msg, lparam);
                handled
            }
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                let delta = hiword(wparam) as u16 as i16 as i32;
                self.on_wheel(msg == WM_MOUSEHWHEEL, delta);
                handled
            }
            WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => {
                if self.view_only {
                    return (None, Deferred::None);
                }
                let scan = ((lparam >> 16) & 0xFF) as u32;
                let extended = lparam & (1 << 24) != 0;
                let down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
                let repeat = down && lparam & (1 << 30) != 0;
                let mut vk_code = wparam as u32;
                // 한글 입력기가 가져간 키(VK_PROCESSKEY). Mac의 Command·Option·Control을
                // 누른 채라면 글자 입력이 아니라 단축키이므로, 입력기의 조합을 취소하고
                // 원래 키로 되돌려 보낸다. (가로챈 Win 키는 입력기가 눌린 줄 모른다.)
                if down && vk_code == vk::PROCESSKEY && self.shortcut_modifier_held() {
                    let himc = ImmGetContext(self.hwnd);
                    if !himc.is_null() {
                        ImmNotifyIME(himc, 0x0015, 0x0004, 0); // NI_COMPOSITIONSTR, CPS_CANCEL
                        ImmReleaseContext(self.hwnd, himc);
                    }
                    let real = MapVirtualKeyW(scan, 1); // MAPVK_VSC_TO_VK
                    if real != 0 {
                        vk_code = real;
                    }
                }
                let d = self.on_key(vk_code, scan, extended, down, repeat);
                (Some(0), d)
            }
            WM_HOOK_KEY => {
                let packed = lparam as u32;
                let d = self.on_key(
                    wparam as u32,
                    packed & 0xFF,
                    packed & 0x100 != 0,
                    packed & 0x8000_0000 == 0,
                    false,
                );
                (Some(0), d)
            }
            // 제어 모드에서는 Alt가 메뉴를 열지 않게 하고, 문자 메시지는 버린다.
            WM_SYSCOMMAND if !self.view_only && (wparam & 0xFFF0) == SC_KEYMENU as usize => handled,
            WM_CHAR | WM_SYSCHAR | WM_DEADCHAR | WM_SYSDEADCHAR if !self.view_only => handled,
            // 입력기가 완성한 글자. 여기서 처리하면 WM_CHAR로 다시 오지 않는다.
            WM_IME_CHAR => {
                self.on_ime_char(wparam as u16);
                handled
            }
            WM_IME_STARTCOMPOSITION => {
                self.place_composition_window();
                (None, Deferred::None)
            }
            WM_KILLFOCUS => {
                self.release_all_keys();
                handled
            }
            WM_ACTIVATE => {
                self.active = loword(wparam) != 0;
                if self.active {
                    if self.clip_pending && self.clipboard_sync {
                        self.send_clipboard(false);
                    }
                } else {
                    self.release_all_keys();
                }
                handled
            }
            WM_CLIPBOARDUPDATE => {
                self.on_local_clipboard_changed();
                handled
            }
            WM_SETCURSOR if loword(lparam as usize) == HTCLIENT => {
                let c = if self.view_only || self.cursor.is_null() { self.arrow } else { self.cursor };
                SetCursor(c);
                (Some(1), Deferred::None)
            }
            WM_GETMINMAXINFO => {
                let info = &mut *(lparam as *mut MINMAXINFO);
                info.ptMinTrackSize = POINT { x: 360, y: 240 };
                handled
            }
            WM_DPICHANGED => (Some(0), Deferred::Move(*(lparam as *const RECT))),
            WM_COMMAND if hiword(wparam) == 0 => (Some(0), self.on_command(loword(wparam) as usize)),
            WM_DROPFILES => (Some(0), self.on_drop(wparam as HDROP)),
            WM_FILES_DONE => {
                let result = *Box::from_raw(lparam as *mut Result<String, String>);
                (Some(0), self.on_files_done(result))
            }
            WM_TIMER => (Some(0), self.on_timer(wparam)),
            WM_CLIP_DOWN => {
                let reason = *Box::from_raw(lparam as *mut String);
                self.clip = None;
                if self.clip_failed || self.closing {
                    return handled;
                }
                self.clip_failed = true;
                (
                    Some(0),
                    Deferred::Notice(format!(
                        "Mac과 글자 클립보드를 연결하지 못했습니다. 화면과 입력은 그대로 쓸 수 있습니다.\n\n{reason}\n\n다시 시도하려면 메뉴 [편집] → [클립보드 자동 동기화]를 껐다가 켜세요."
                    )),
                )
            }
            WM_CLOSE => (Some(0), Deferred::Close(None)),
            WM_DESTROY => {
                self.closing = true;
                self.release_all_keys();
                self.writer.shutdown();
                self.grab = None;
                self.clip = None;
                if self.fullscreen {
                    // 전체 화면에서는 메뉴가 창에서 떨어져 있으므로 직접 없앤다.
                    DestroyMenu(self.menu);
                }
                RemoveClipboardFormatListener(self.hwnd);
                if !self.cursor.is_null() {
                    DestroyIcon(self.cursor);
                    self.cursor = null_mut();
                }
                PostQuitMessage(0);
                handled
            }
            _ => (None, Deferred::None),
        }
    }
}

static FULLSCREEN_HINT_SHOWN: AtomicBool = AtomicBool::new(false);

unsafe fn toggle_fullscreen(cell: &RefCell<Session>, hwnd: HWND) {
    let (enter, menu, restore) = {
        let mut s = cell.borrow_mut();
        s.fullscreen = !s.fullscreen;
        if s.fullscreen {
            s.restore.length = size_of::<WINDOWPLACEMENT>() as u32;
            GetWindowPlacement(hwnd, &mut s.restore);
        }
        (s.fullscreen, s.menu, s.restore)
    };
    if enter {
        let mut mi: MONITORINFO = zeroed();
        mi.cbSize = size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut mi);
        SetWindowLongPtrW(hwnd, GWL_STYLE, (WS_POPUP | WS_VISIBLE) as isize);
        SetMenu(hwnd, null_mut());
        let r = mi.rcMonitor;
        SetWindowPos(
            hwnd,
            HWND_TOP,
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            SWP_FRAMECHANGED | SWP_NOOWNERZORDER,
        );
    } else {
        SetWindowLongPtrW(hwnd, GWL_STYLE, (WS_OVERLAPPEDWINDOW | WS_VISIBLE) as isize);
        SetMenu(hwnd, menu);
        SetWindowPlacement(hwnd, &restore);
        SetWindowPos(
            hwnd,
            null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
        );
    }
    {
        let mut s = cell.borrow_mut();
        s.update_menu();
        s.relayout();
    }
    // 안내는 전환을 모두 끝낸 뒤에 띄운다. 상자가 떠 있는 동안 전환 명령이
    // 또 들어와도 창 상태와 `fullscreen` 값이 어긋나지 않게 하기 위해서다.
    if enter && !FULLSCREEN_HINT_SHOWN.swap(true, Ordering::Relaxed) {
        message_box(
            hwnd,
            "전체 화면을 끝내려면 Ctrl+Alt+Enter를 누르세요.",
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

unsafe fn run_deferred(cell: &RefCell<Session>, hwnd: HWND, deferred: Deferred) {
    match deferred {
        Deferred::None => {}
        Deferred::Close(message) => {
            if let Some(text) = message {
                message_box(hwnd, &text, MB_OK | MB_ICONWARNING);
            }
            DestroyWindow(hwnd);
        }
        Deferred::Fullscreen => toggle_fullscreen(cell, hwnd),
        Deferred::Settings => {
            // 설정 창은 다른 메시지를 계속 처리하므로 빌림을 잡지 않은 채로 띄운다.
            let mut edited = {
                let mut s = cell.borrow_mut();
                s.release_all_keys();
                s.current_settings()
            };
            if show_settings(hwnd, &mut edited) {
                let needs_reconnect = cell.borrow_mut().apply_settings(edited);
                if needs_reconnect {
                    message_box(
                        hwnd,
                        "품질과 전송 방식은 다음 연결부터 적용됩니다.\n나머지 설정은 바로 적용했습니다.",
                        MB_OK | MB_ICONINFORMATION,
                    );
                }
            }
        }
        Deferred::About => {
            let (name, host, w, h) = {
                let s = cell.borrow();
                (s.name.clone(), s.host_label.clone(), s.fb_w, s.fb_h)
            };
            message_box(
                hwnd,
                &format!(
                    "{APP_TITLE} for Windows {}\n\nmacOS 화면 공유(VNC) 서버에 접속하는 클라이언트입니다.\n\n연결: {name} ({host})\n원격 화면: {w} × {h}\n\n전체 화면 전환: Ctrl+Alt+Enter",
                    env!("CARGO_PKG_VERSION")
                ),
                MB_OK | MB_ICONINFORMATION,
            );
        }
        Deferred::Notice(text) => {
            message_box(hwnd, &text, MB_OK | MB_ICONINFORMATION);
        }
        Deferred::PickFiles => {
            let paths = pick_files(hwnd);
            if !paths.is_empty() {
                let next = cell.borrow_mut().start_transfer(Job::Upload(paths));
                run_deferred(cell, hwnd, next);
            }
        }
        Deferred::Move(r) => {
            SetWindowPos(
                hwnd,
                null_mut(),
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            cell.borrow_mut().relayout();
        }
    }
}

/// 보낼 파일을 고르는 표준 창. 취소하면 빈 목록.
unsafe fn pick_files(owner: HWND) -> Vec<String> {
    let mut buf = vec![0u16; 32 * 1024];
    let title = wide("Mac으로 보낼 파일 선택");
    let mut ofn: OPENFILENAMEW = zeroed();
    ofn.lStructSize = size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = owner;
    ofn.lpstrFile = buf.as_mut_ptr();
    ofn.nMaxFile = buf.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.Flags = OFN_EXPLORER | OFN_ALLOWMULTISELECT | OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR;
    if GetOpenFileNameW(&mut ofn) == 0 {
        return Vec::new();
    }
    // 하나를 고르면 전체 경로 하나, 여럿이면 "폴더\0이름1\0이름2\0\0" 형태다.
    let parts: Vec<String> = buf
        .split(|&c| c == 0)
        .take_while(|p| !p.is_empty())
        .map(String::from_utf16_lossy)
        .collect();
    match parts.len() {
        0 => Vec::new(),
        1 => parts,
        _ => parts[1..]
            .iter()
            .map(|name| format!("{}\\{}", parts[0].trim_end_matches('\\'), name))
            .collect(),
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lparam as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        if let Some(cell) = (cs.lpCreateParams as *const RefCell<Session>).as_ref() {
            cell.borrow_mut().hwnd = hwnd;
        }
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let cell = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<Session>;
    let Some(cell) = cell.as_ref() else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    if msg == WM_NCDESTROY {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    #[cfg(feature = "selftest")]
    if msg == super::selftest::WM_SELFTEST_SHOT {
        super::selftest::shot(hwnd, wparam);
        return 0;
    }
    #[cfg(feature = "selftest")]
    if msg == super::selftest::WM_SELFTEST_DROP {
        if let Some(path) = super::selftest::atom_text(wparam) {
            let next = cell.borrow_mut().start_transfer(Job::Upload(vec![path]));
            run_deferred(cell, hwnd, next);
        }
        return 0;
    }
    // 처리 도중 다시 들어온 메시지는 기본 처리에 맡긴다.
    let (result, deferred) = match cell.try_borrow_mut() {
        Ok(mut s) => s.handle(msg, wparam, lparam),
        Err(_) => (None, Deferred::None),
    };
    run_deferred(cell, hwnd, deferred);
    match result {
        Some(r) => r,
        None => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn build_menu() -> HMENU {
    let bar = CreateMenu();
    let add = |menu: HMENU, id: usize, text: &str| {
        let w = wide(text);
        AppendMenuW(menu, MF_STRING, id, w.as_ptr());
    };
    let sep = |menu: HMENU| {
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
    };
    let sub = |title: &str| -> HMENU {
        let m = CreatePopupMenu();
        let w = wide(title);
        AppendMenuW(bar, MF_POPUP, m as usize, w.as_ptr());
        m
    };

    let m = sub("연결(&C)");
    add(m, IDM_SETTINGS, "설정(&S)...");
    sep(m);
    add(m, IDM_DISCONNECT, "연결 끊기(&D)");

    let m = sub("파일(&F)");
    add(m, IDM_SEND_FILES, "파일을 Mac으로 보내기(&S)...");
    add(m, IDM_FETCH, "Mac에서 선택한 항목 가져오기(&G)");
    sep(m);
    let hint = wide("파일을 이 창에 끌어다 놓아도 Mac으로 보냅니다");
    AppendMenuW(m, MF_STRING | MF_GRAYED, 0, hint.as_ptr());

    let m = sub("보기(&V)");
    add(m, IDM_FIT, "창 크기에 맞춤(&F)");
    add(m, IDM_ACTUAL, "실제 크기(&A)");
    sep(m);
    add(m, IDM_FULLSCREEN, "전체 화면(&S)\tCtrl+Alt+Enter");

    let m = sub("제어(&O)");
    add(m, IDM_CONTROL, "제어 모드(&C)");
    add(m, IDM_OBSERVE, "관찰 모드(&O)");
    sep(m);
    add(m, IDM_GRAB, "Windows 키와 Alt+Tab을 Mac으로 보내기(&W)");

    let m = sub("키 보내기(&K)");
    add(m, IDM_KEY_SPOTLIGHT, "Command+Space (Spotlight)");
    add(m, IDM_KEY_SWITCH_APP, "Command+Tab (앱 전환)");
    add(m, IDM_KEY_MISSION, "Control+↑ (Mission Control)");
    add(m, IDM_KEY_INPUT_SOURCE, "Control+Space (입력 소스 전환)");
    sep(m);
    add(m, IDM_KEY_QUIT_APP, "Command+Q (앱 종료)");
    add(m, IDM_KEY_FORCE_QUIT, "Command+Option+Esc (강제 종료)");
    add(m, IDM_KEY_LOCK, "Control+Command+Q (화면 잠금)");

    let m = sub("편집(&E)");
    add(m, IDM_SEND_CLIP, "클립보드를 Mac으로 보내기(&S)");
    add(m, IDM_TYPE_CLIP, "클립보드 텍스트를 키 입력으로 보내기(&T)");
    sep(m);
    add(m, IDM_CLIP_SYNC, "클립보드 자동 동기화(&A)");

    let m = sub("도움말(&H)");
    add(m, IDM_TRANSFER_LOG, "파일 전송 기록 열기(&L)");
    sep(m);
    add(m, IDM_ABOUT, "정보(&A)...");
    bar
}

fn register_class() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        let name = wide(CLASS_NAME);
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance(),
            hIcon: app_icon(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: name.as_ptr(),
            hIconSm: app_icon(),
        };
        RegisterClassExW(&wc);
    });
}

fn spawn_reader(mut reader: Reader, shared: Arc<Shared>) {
    thread::spawn(move || loop {
        if let Err(e) = reader.poll(&mut |ev| shared.push(ev)) {
            shared.close(e.to_string());
            break;
        }
    });
}

/// 세션 창을 띄우고 닫힐 때까지 메시지를 처리한다.
pub fn run(start: SessionStart, config: &mut Config, path: &Path) {
    register_class();
    let SessionStart { reader, writer, info, host_label, host, username, password } = start;
    let settings = config.settings.clone();
    let settings_local_ime = settings.local_ime;
    let fb = reader.framebuffer();
    unsafe {
        let menu = build_menu();
        let cell = Box::new(RefCell::new(Session {
            hwnd: null_mut(),
            writer: writer.clone(),
            fb,
            shared: Arc::new(Shared { pending: Mutex::new(Pending::default()), hwnd: 0 }),
            name: if info.name.is_empty() { host_label.clone() } else { info.name.clone() },
            host_label,
            menu,
            fit: settings.fit_to_window,
            view_only: settings.view_only,
            clipboard_sync: settings.clipboard_sync,
            grab_keys: settings.grab_system_keys,
            settings,
            config: config.clone(),
            config_path: path.to_path_buf(),
            grab: None,
            clip: None,
            clip_failed: false,
            fullscreen: false,
            restore: zeroed(),
            fb_w: info.width,
            fb_h: info.height,
            view: Fit::default(),
            back: Vec::new(),
            direct: true,
            scroll: (0, 0),
            in_layout: false,
            buttons: 0,
            pointer: (0, 0),
            pressed: HashMap::new(),
            wheel: (0, 0),
            mouse: (0, 0),
            high_surrogate: None,
            shape: None,
            cursor: null_mut(),
            cursor_for: (0, 0),
            arrow: LoadCursorW(null_mut(), IDC_ARROW),
            last_remote_clip: String::new(),
            last_sent_clip: String::new(),
            own_clip_seq: 0,
            clip_pending: false,
            clip_retries: 0,
            active: false,
            closing: false,
            remote: Remote {
                host,
                port: config.settings.ssh_port,
                user: if config.settings.ssh_user.trim().is_empty() {
                    username
                } else {
                    config.settings.ssh_user.trim().to_string()
                },
            },
            password,
            transfer_busy: false,
            transfer_is_upload: false,
            status: None,
            fetch_pending: false,
            fetch_ticks: 0,
        }));

        // 처음 창 크기: 작업 영역의 85% 안에서 원격 화면 비율에 맞춘다.
        let mut work: RECT = zeroed();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut work as *mut RECT as *mut _, 0);
        let avail_w = ((work.right - work.left) as usize * 85 / 100).max(360);
        let avail_h = ((work.bottom - work.top) as usize * 85 / 100).max(240);
        let fitted = if info.width <= avail_w && info.height <= avail_h {
            Fit { width: info.width.max(360), height: info.height.max(240), off_x: 0, off_y: 0 }
        } else {
            scale::fit(info.width, info.height, avail_w, avail_h)
        };
        let mut rc = RECT { left: 0, top: 0, right: fitted.width as i32, bottom: fitted.height as i32 };
        AdjustWindowRectEx(&mut rc, WS_OVERLAPPEDWINDOW, 1, 0);
        let (ww, wh) = (rc.right - rc.left, rc.bottom - rc.top);
        let x = work.left + ((work.right - work.left) - ww).max(0) / 2;
        let y = work.top + ((work.bottom - work.top) - wh).max(0) / 2;

        let class = wide(CLASS_NAME);
        let title = wide(APP_TITLE);
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW,
            x,
            y,
            ww,
            wh,
            null_mut(),
            menu,
            hinstance(),
            &*cell as *const RefCell<Session> as *const _,
        );
        if hwnd.is_null() {
            writer.shutdown();
            DestroyMenu(menu);
            message_box(null_mut(), "세션 창을 만들지 못했습니다.", MB_OK | MB_ICONERROR);
            return;
        }
        // 기본값은 Windows 입력기로 한글을 조합해 완성된 글자를 보내는 방식이다.
        // 끄면 입력기를 떼어 내고 글자 키를 자판 위치 그대로 보낸다.
        if !settings_local_ime {
            ImmAssociateContext(hwnd, null_mut());
        }
        AddClipboardFormatListener(hwnd);
        DragAcceptFiles(hwnd, 1);
        let shared = Arc::new(Shared { pending: Mutex::new(Pending::default()), hwnd: hwnd as isize });
        {
            let mut s = cell.borrow_mut();
            s.shared = shared.clone();
            s.apply_grab();
            s.apply_clip_bridge();
            s.update_title();
            s.update_menu();
            s.relayout();
        }
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        spawn_reader(reader, shared);

        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        // 세션 중에 바꾼 보기·제어 설정을 다음에도 쓴다.
        let s = cell.borrow();
        config.settings = s.current_settings();
        let _ = config.save(path);
    }
}
