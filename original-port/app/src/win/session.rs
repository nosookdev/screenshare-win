//! 원격 화면을 보여 주고 입력을 보내는 세션 창.
//!
//! 창 프로시저는 `RefCell<Session>`을 잠깐씩만 빌린다. 다른 메시지를 다시
//! 불러들일 수 있는 호출(창 크기 변경, 메시지 상자, 창 파괴)은 빌림을 놓은
//! 뒤 `Deferred`로 처리한다.

use std::cell::RefCell;
use std::collections::HashMap;
use std::mem::{size_of, zeroed};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Once};
use std::thread;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::DataExchange::*;
use windows_sys::Win32::System::Memory::*;
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::Input::Ime::ImmAssociateContext;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use screenshare_core::config::{Config, Settings};
use screenshare_core::keymap::{char_keysym, keysym, modifier_keysym, special_keysym, vk};
use screenshare_core::recovered::{pointer_from_win32, RecoveredOptions};
use screenshare_core::rfb::{CursorShape, Framebuffer, Reader, Rect, ServerEvent, Writer};
use screenshare_core::scale::{self, Fit};

use super::connect::SessionStart;
use super::keyboard::{self, SystemKeyGrab, WM_HOOK_KEY};
use super::{app_icon, hinstance, message_box, wide, APP_TITLE};

const WM_SERVER: u32 = WM_APP + 10;
const WM_CLIP_UNSUPPORTED: u32 = WM_APP + 11;
const CLASS_NAME: &str = "ScreenSharingPortSession";
const CF_UNICODETEXT: u32 = 13;
/// 클립보드로 주고받는 텍스트의 최대 길이(UTF-16 단위).
const MAX_CLIPBOARD: usize = 1024 * 1024;
/// "입력으로 보내기"의 최대 글자 수.
const MAX_TYPED: usize = 4000;

const IDM_DISCONNECT: usize = 101;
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
const IDM_ABOUT: usize = 190;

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
    Notify(String),
    Move(RECT),
}

struct Session {
    hwnd: HWND,
    writer: Writer,
    fb: Arc<Mutex<Framebuffer>>,
    shared: Arc<Shared>,
    settings: Settings,
    name: String,
    host_label: String,
    menu: HMENU,
    fit: bool,
    view_only: bool,
    recovered: RecoveredOptions,
    clipboard_sync: bool,
    grab_keys: bool,
    grab: Option<SystemKeyGrab>,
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
    // 커서
    shape: Option<CursorShape>,
    cursor: HCURSOR,
    cursor_for: (usize, usize),
    arrow: HCURSOR,
    // 클립보드
    last_remote_clip: String,
    last_sent_clip: String,
    clip_pending: bool,
    active: bool,
    closing: bool,
    #[cfg(feature = "selftest")]
    qa_stage: u32,
    #[cfg(feature = "selftest")]
    qa_paints: u32,
}

fn lock_fb(fb: &Mutex<Framebuffer>) -> MutexGuard<'_, Framebuffer> {
    fb.lock().unwrap_or_else(|e| e.into_inner())
}

unsafe fn client_size(hwnd: HWND) -> (usize, usize) {
    let mut rc: RECT = zeroed();
    GetClientRect(hwnd, &mut rc);
    (
        (rc.right - rc.left).max(0) as usize,
        (rc.bottom - rc.top).max(0) as usize,
    )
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

    unsafe fn set_scrollbar(
        &self,
        bar: SCROLLBAR_CONSTANTS,
        content: usize,
        page: usize,
        pos: i32,
    ) {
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
                    off_x: if fw < cw {
                        ((cw - fw) / 2) as i32
                    } else {
                        -self.scroll.0
                    },
                    off_y: if fh < ch {
                        ((ch - fh) / 2) as i32
                    } else {
                        -self.scroll.1
                    },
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
                scale::resample(
                    &fb.data,
                    fw,
                    fh,
                    &mut self.back,
                    vw,
                    vh,
                    &Rect::new(0, 0, vw, vh),
                );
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
            RECT {
                left: rc.left,
                top: rc.top,
                right: rc.right,
                bottom: rc.bottom.min(img.top),
            },
            RECT {
                left: rc.left,
                top: rc.top.max(img.bottom),
                right: rc.right,
                bottom: rc.bottom,
            },
            RECT {
                left: rc.left,
                top: mid_top,
                right: rc.right.min(img.left),
                bottom: mid_bottom,
            },
            RECT {
                left: rc.left.max(img.right),
                top: mid_top,
                right: rc.right,
                bottom: mid_bottom,
            },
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
                    FillRect(
                        hdc,
                        &RECT {
                            left: x0,
                            top: y0,
                            right: x1,
                            bottom: y1,
                        },
                        black,
                    );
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
            PostMessageW(
                self.hwnd,
                WM_SETCURSOR,
                self.hwnd as usize,
                HTCLIENT as isize,
            );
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
        pointer_from_win32(rx as i64, ry as i64, self.fb_w, self.fb_h).unwrap_or(self.pointer)
    }

    fn send_pointer(&mut self) {
        if !self.view_only {
            let _ = self
                .writer
                .pointer(self.buttons, self.pointer.0, self.pointer.1);
        }
    }

    unsafe fn on_mouse(&mut self, msg: u32, lparam: LPARAM) {
        if self.view_only {
            return;
        }
        let (x, y) = point(lparam);
        if self.buttons == 0
            && (x < self.view.off_x
                || y < self.view.off_y
                || x >= self.view.off_x + self.view.width as i32
                || y >= self.view.off_y + self.view.height as i32)
        {
            return;
        }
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
        let acc = if horizontal {
            &mut self.wheel.1
        } else {
            &mut self.wheel.0
        };
        *acc += delta;
        let steps = *acc / 120;
        *acc -= steps * 120;
        // 버튼 4/5 = 위/아래, 6/7 = 왼쪽/오른쪽.
        let bit: u8 = match (horizontal, steps > 0) {
            (false, true) => 1 << 3,
            (false, false) => 1 << 4,
            (true, false) => 1 << 5,
            (true, true) => 1 << 6,
        };
        for _ in 0..steps.unsigned_abs().min(20) {
            let _ = self
                .writer
                .pointer(self.buttons | bit, self.pointer.0, self.pointer.1);
            let _ = self
                .writer
                .pointer(self.buttons, self.pointer.0, self.pointer.1);
        }
    }

    // ───────────── 키보드 ─────────────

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
    fn on_key(
        &mut self,
        vk_code: u32,
        scan: u32,
        extended: bool,
        down: bool,
        repeat: bool,
    ) -> Deferred {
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
            if repeat && self.pressed.contains_key(&id) {
                return Deferred::None;
            }
            m
        } else {
            match vk_code {
                vk::HANGUL => {
                    if self.settings.hangul_switches_input && !repeat {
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

    // ───────────── 클립보드 ─────────────

    unsafe fn send_clipboard(&mut self, force: bool) {
        self.clip_pending = false;
        if self.view_only {
            return;
        }
        let Some(text) = read_clipboard(self.hwnd) else {
            return;
        };
        let normalized = text.replace("\r\n", "\n");
        if normalized.chars().any(|c| c as u32 > 255) {
            if force {
                PostMessageW(self.hwnd, WM_CLIP_UNSUPPORTED, 0, 0);
            }
            return;
        }
        if !force && (normalized == self.last_remote_clip || normalized == self.last_sent_clip) {
            return;
        }
        if self.writer.cut_text(&normalized).is_ok() {
            self.last_sent_clip = normalized;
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
        let mut title = format!("{} — {}", self.name, APP_TITLE);
        if self.view_only {
            title.push_str(" [관찰 모드]");
        }
        let w = wide(&title);
        SetWindowTextW(self.hwnd, w.as_ptr());
    }

    unsafe fn update_menu(&self) {
        let check = |id: usize, on: bool| {
            CheckMenuItem(
                self.menu,
                id as u32,
                MF_BYCOMMAND | if on { MF_CHECKED } else { MF_UNCHECKED },
            );
        };
        let enable = |id: usize, on: bool| {
            EnableMenuItem(
                self.menu,
                id as u32,
                MF_BYCOMMAND | if on { MF_ENABLED } else { MF_GRAYED },
            );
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
            IDM_FIT | IDM_ACTUAL => {
                self.recovered
                    .apply("scaled", if id == IDM_FIT { "1" } else { "0" });
                self.fit = self.recovered.should_scale_screen != 0;
                self.scroll = (0, 0);
                self.relayout();
            }
            IDM_FULLSCREEN => return Deferred::Fullscreen,
            IDM_CONTROL | IDM_OBSERVE => {
                self.release_all_keys();
                if id == IDM_OBSERVE && self.buttons != 0 {
                    let _ = self.writer.pointer(0, self.pointer.0, self.pointer.1);
                    self.buttons = 0;
                    ReleaseCapture();
                }
                self.recovered
                    .apply("control", if id == IDM_OBSERVE { "0" } else { "1" });
                self.view_only = self.recovered.control_type == 0;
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
                self.recovered.apply(
                    "sharePasteboard",
                    if self.clipboard_sync { "0" } else { "1" },
                );
                self.clipboard_sync = self.recovered.should_share_pasteboard != 0;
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
            IDM_ABOUT => return Deferred::About,
            _ => {}
        }
        self.update_menu();
        Deferred::None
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
        for ev in events {
            match ev {
                ServerEvent::Resize { .. } => self.relayout(),
                ServerEvent::Cursor(shape) => self.set_shape(shape),
                ServerEvent::CutText(text) => {
                    if self.clipboard_sync {
                        let normalized = text.replace("\r\n", "\n");
                        if normalized != self.last_remote_clip
                            && write_clipboard(self.hwnd, &normalized)
                        {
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
            _ => Deferred::None,
        }
    }

    unsafe fn handle(
        &mut self,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> (Option<LRESULT>, Deferred) {
        let handled = (Some(0), Deferred::None);
        match msg {
            WM_SERVER => (Some(0), self.on_server()),
            WM_CLIP_UNSUPPORTED => (Some(0),Deferred::Notify("한글 등의 문자는 이 연결의 표준 클립보드로 전송할 수 없습니다. 메뉴에서 클립보드를 키 입력으로 보내기를 사용하세요.".into())),
            WM_PAINT => {
                #[cfg(feature="selftest")] {self.qa_paints+=1;}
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
                let d = self.on_key(wparam as u32, scan, extended, down, repeat);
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
            WM_CLOSE => (Some(0), Deferred::Close(None)),
            WM_DESTROY => {
                self.closing = true;
                self.release_all_keys();
                self.writer.shutdown();
                self.grab = None;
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

#[cfg(feature = "selftest")]
unsafe fn qa_save_render(s: &Session, name: &str) {
    let mut rc: RECT = zeroed();
    GetClientRect(s.hwnd, &mut rc);
    let (w, h) = ((rc.right - rc.left).max(1), (rc.bottom - rc.top).max(1));
    let dc = CreateCompatibleDC(null_mut());
    let mut bmi: BITMAPINFO = zeroed();
    bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = w;
    bmi.bmiHeader.biHeight = h;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    let mut bits = null_mut();
    let bitmap = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if bitmap.is_null() {
        return;
    }
    let old = SelectObject(dc, bitmap);
    s.draw(dc, rc);
    GdiFlush();
    let len = w as usize * h as usize * 4;
    let mut data = Vec::new();
    data.extend_from_slice(b"BM");
    data.extend_from_slice(&(54u32 + len as u32).to_le_bytes());
    data.extend_from_slice(&[0; 4]);
    data.extend_from_slice(&54u32.to_le_bytes());
    data.extend_from_slice(std::slice::from_raw_parts(
        &bmi.bmiHeader as *const _ as *const u8,
        40,
    ));
    data.extend_from_slice(std::slice::from_raw_parts(bits as *const u8, len));
    let _ = std::fs::write(super::e2e::image_path(name), data);
    SelectObject(dc, old);
    DeleteObject(bitmap);
    DeleteDC(dc);
}
#[cfg(feature = "selftest")]
unsafe fn qa_step(cell: &RefCell<Session>, hwnd: HWND) {
    use serde_json::json;
    let stage = cell.borrow().qa_stage;
    if stage == 0 {
        let s = cell.borrow();
        let fb = lock_fb(&s.fb);
        let colorful = fb.data.iter().filter(|x| **x != 0).take(1000).count() > 500;
        if !colorful || s.qa_paints == 0 {
            return;
        }
        super::e2e::note(
            "firstFrame",
            json!({"width":fb.width,"height":fb.height,"coloredPixels":true}),
        );
        drop(fb);
        qa_save_render(&s, "fit-render.bmp");
        super::e2e::note("paintMessages", json!(s.qa_paints));
        drop(s);
        let mut s = cell.borrow_mut();
        let lp = ((60u32 << 16) | 50) as LPARAM;
        s.on_mouse(WM_LBUTTONDOWN, lp);
        s.on_key(0x41, 0x1e, false, true, false);
        s.on_command(IDM_OBSERVE);
        s.writer.cut_text("QA:OBSERVE-BEGIN").ok();
        s.on_mouse(WM_MOUSEMOVE, lp);
        s.on_key(0x42, 0x30, false, true, false);
        s.writer.cut_text("QA:OBSERVE-END").ok();
        super::e2e::note("observeMode", json!(s.view_only && s.buttons == 0));
        s.on_command(IDM_CONTROL);
        s.on_key(0x7b, 0x58, false, true, false);
        s.on_key(0x7b, 0x58, false, false, false);
        s.qa_stage = 1;
        drop(s);
        SetWindowPos(
            hwnd,
            null_mut(),
            0,
            0,
            640,
            420,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    } else if stage == 1 {
        let mut s = cell.borrow_mut();
        if s.fb_w != 720 || s.fb_h != 450 {
            return;
        }
        super::e2e::note("remoteResize", json!({"width":s.fb_w,"height":s.fb_h}));
        qa_save_render(&s, "fit-small-render.bmp");
        super::e2e::note("scaledFit", json!(s.fit && s.view.width < s.fb_w));
        s.on_command(IDM_ACTUAL);
        qa_save_render(&s, "actual-render.bmp");
        super::e2e::note("actualSizeMode", json!(!s.fit));
        s.qa_stage = 2;
    } else if stage == 2 {
        cell.borrow_mut().qa_stage = 3;
        toggle_fullscreen(cell, hwnd);
        super::e2e::note("fullscreenEntered", json!(cell.borrow().fullscreen));
    } else if stage == 3 {
        qa_save_render(&cell.borrow(), "fullscreen-render.bmp");
        toggle_fullscreen(cell, hwnd);
        super::e2e::note("fullscreenExited", json!(!cell.borrow().fullscreen));
        cell.borrow_mut().qa_stage = 4;
    } else {
        let s = cell.borrow();
        let passed = s.qa_paints > 0 && !s.fullscreen && s.fb_w > 0 && s.fb_h > 0;
        drop(s);
        KillTimer(hwnd, 0xe2e);
        super::e2e::finish(passed);
        run_deferred(cell, hwnd, Deferred::Close(None));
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
        Deferred::Notify(text) => {
            message_box(hwnd, &text, MB_OK | MB_ICONINFORMATION);
        }
        Deferred::Close(message) => {
            if let Some(text) = message {
                message_box(hwnd, &text, MB_OK | MB_ICONWARNING);
            }
            DestroyWindow(hwnd);
        }
        Deferred::Fullscreen => toggle_fullscreen(cell, hwnd),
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

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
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
    if super::e2e::active()
        && matches!(
            msg,
            WM_KEYDOWN
                | WM_KEYUP
                | WM_SYSKEYDOWN
                | WM_SYSKEYUP
                | WM_CHAR
                | WM_SYSCHAR
                | WM_DEADCHAR
                | WM_SYSDEADCHAR
                | WM_MOUSEMOVE
                | WM_LBUTTONDOWN
                | WM_LBUTTONUP
                | WM_LBUTTONDBLCLK
                | WM_RBUTTONDOWN
                | WM_RBUTTONUP
                | WM_MBUTTONDOWN
                | WM_MBUTTONUP
                | WM_MOUSEWHEEL
                | WM_MOUSEHWHEEL
                | WM_CLIPBOARDUPDATE
                | WM_COMMAND
        )
    {
        return 0;
    }
    #[cfg(feature = "selftest")]
    if msg == super::selftest::WM_SELFTEST_SHOT {
        super::selftest::shot(hwnd, wparam);
        return 0;
    }
    #[cfg(feature = "selftest")]
    if msg == WM_TIMER && wparam == 0xe2e {
        qa_step(cell, hwnd);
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
    add(m, IDM_DISCONNECT, "연결 끊기(&D)");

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
    let SessionStart {
        reader,
        writer,
        info,
        host_label,
        connection,
    } = start;
    let settings = config.settings.clone();
    let fb = reader.framebuffer();
    unsafe {
        let menu = build_menu();
        let cell = Box::new(RefCell::new(Session {
            hwnd: null_mut(),
            writer: writer.clone(),
            fb,
            shared: Arc::new(Shared {
                pending: Mutex::new(Pending::default()),
                hwnd: 0,
            }),
            name: if info.name.is_empty() {
                host_label.clone()
            } else {
                info.name.clone()
            },
            host_label,
            menu,
            fit: info.recovered_options.should_scale_screen != 0,
            view_only: info.recovered_options.control_type == 0,
            recovered: info.recovered_options,
            clipboard_sync: info.recovered_options.should_share_pasteboard != 0,
            grab_keys: settings.grab_system_keys,
            settings,
            grab: None,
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
            shape: None,
            cursor: null_mut(),
            cursor_for: (0, 0),
            arrow: LoadCursorW(null_mut(), IDC_ARROW),
            last_remote_clip: String::new(),
            last_sent_clip: String::new(),
            clip_pending: false,
            active: false,
            closing: false,
            #[cfg(feature = "selftest")]
            qa_stage: 0,
            #[cfg(feature = "selftest")]
            qa_paints: 0,
        }));

        // 처음 창 크기: 작업 영역의 85% 안에서 원격 화면 비율에 맞춘다.
        let mut work: RECT = zeroed();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut work as *mut RECT as *mut _, 0);
        let avail_w = ((work.right - work.left) as usize * 85 / 100).max(360);
        let avail_h = ((work.bottom - work.top) as usize * 85 / 100).max(240);
        let fitted = if info.width <= avail_w && info.height <= avail_h {
            Fit {
                width: info.width.max(360),
                height: info.height.max(240),
                off_x: 0,
                off_y: 0,
            }
        } else {
            scale::fit(info.width, info.height, avail_w, avail_h)
        };
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: fitted.width as i32,
            bottom: fitted.height as i32,
        };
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
            message_box(
                null_mut(),
                "세션 창을 만들지 못했습니다.",
                MB_OK | MB_ICONERROR,
            );
            return;
        }
        // 한글 입력기가 키를 가로채지 않게 한다(조합은 원격 Mac이 한다).
        ImmAssociateContext(hwnd, null_mut());
        AddClipboardFormatListener(hwnd);
        let shared = Arc::new(Shared {
            pending: Mutex::new(Pending::default()),
            hwnd: hwnd as isize,
        });
        {
            let mut s = cell.borrow_mut();
            s.shared = shared.clone();
            s.apply_grab();
            s.update_title();
            s.update_menu();
            s.relayout();
        }
        #[cfg(feature = "selftest")]
        let test = super::e2e::active();
        #[cfg(not(feature = "selftest"))]
        let test = false;
        ShowWindow(hwnd, if test { SW_SHOWNOACTIVATE } else { SW_SHOW });
        if !test {
            SetForegroundWindow(hwnd);
        }
        #[cfg(feature = "selftest")]
        if super::e2e::active() {
            super::e2e::note("authenticated", serde_json::json!(true));
            super::e2e::note("securityType", serde_json::json!(info.security_used));
            super::e2e::note("authBackend", serde_json::json!(info.auth_backend));
            FULLSCREEN_HINT_SHOWN.store(true, Ordering::Relaxed);
            SetTimer(hwnd, 0xe2e, 500, None);
        }
        if info.recovered_options.open_in_full_screen != 0 {
            toggle_fullscreen(&cell, hwnd);
        }
        spawn_reader(reader, shared);

        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        // 세션 중에 바꾼 보기·제어 설정을 다음에도 쓴다.
        let s = cell.borrow();
        if let Some(c) = config.connections.iter_mut().find(|c| {
            c.host.eq_ignore_ascii_case(&connection.host)
                && c.port == connection.port
                && c.username == connection.username
        }) {
            c.view_only = Some(s.view_only);
            c.fit_to_window = Some(s.fit);
            c.clipboard_sync = Some(s.clipboard_sync);
        }
        config.settings.view_only = s.view_only;
        config.settings.fit_to_window = s.fit;
        config.settings.clipboard_sync = s.clipboard_sync;
        config.settings.grab_system_keys = s.grab_keys;
        let _ = config.save(path);
    }
}
