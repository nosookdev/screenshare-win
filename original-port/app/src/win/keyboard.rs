//! 키 입력 해석과 시스템 키 가로채기.

use std::ptr::null_mut;
use std::sync::atomic::{AtomicIsize, Ordering};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, MapVirtualKeyW, ToUnicode,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetForegroundWindow, PostMessageW, SetWindowsHookExW, UnhookWindowsHookEx,
    HHOOK, KBDLLHOOKSTRUCT, WH_KEYBOARD_LL, WM_APP, WM_KEYUP, WM_SYSKEYUP,
};

use screenshare_core::keymap::{char_keysym, vk};

use super::hinstance;

/// 가로챈 키를 세션 창에 알리는 메시지.
/// wParam = 가상 키, lParam = 스캔 코드 | 확장(비트 8) | 뗌(비트 31).
pub const WM_HOOK_KEY: u32 = WM_APP + 20;

const MAPVK_VK_TO_CHAR: u32 = 2;
const MAPVK_VSC_TO_VK_EX: u32 = 3;
const LLKHF_EXTENDED: u32 = 0x01;
const LLKHF_ALTDOWN: u32 = 0x20;

static HOOK_TARGET: AtomicIsize = AtomicIsize::new(0);

pub fn is_down(vk_code: u32) -> bool {
    unsafe { GetKeyState(vk_code as i32) < 0 }
}

/// 일반 수정 키(VK_SHIFT 등)를 좌우가 구분된 가상 키로 바꾼다.
pub fn resolve_side(vk_code: u32, scan: u32, extended: bool) -> u32 {
    match vk_code {
        vk::SHIFT => {
            let v = unsafe { MapVirtualKeyW(scan, MAPVK_VSC_TO_VK_EX) };
            if v == vk::RSHIFT {
                vk::RSHIFT
            } else {
                vk::LSHIFT
            }
        }
        vk::CONTROL => {
            if extended {
                vk::RCONTROL
            } else {
                vk::LCONTROL
            }
        }
        vk::MENU => {
            if extended {
                vk::RMENU
            } else {
                vk::LMENU
            }
        }
        other => other,
    }
}

/// 문자 키의 키심. Ctrl/Alt는 무시하고 Shift·CapsLock만 반영한 글자를 쓴다
/// (단축키 조합에서도 원격이 기본 글자를 받도록).
pub fn char_key(vk_code: u32, scan: u32) -> Option<u32> {
    let shift = is_down(vk::SHIFT);
    let caps = unsafe { GetKeyState(vk::CAPITAL as i32) } & 1 != 0;
    // 글자 키는 자판 위치 기준의 영문자로 보낸다. 한글 등 비라틴 자판에서도
    // 원격 Mac이 자기 입력 소스로 조합할 수 있어야 하기 때문이다.
    if (0x41..=0x5A).contains(&vk_code) {
        let upper = shift != caps;
        return Some(if upper { vk_code } else { vk_code + 0x20 });
    }
    let mut state = [0u8; 256];
    if shift {
        state[vk::SHIFT as usize] = 0x80;
    }
    if caps {
        state[vk::CAPITAL as usize] = 1;
    }
    let mut buf = [0u16; 8];
    // 플래그 4: 커널의 키보드 상태(조합 중인 dead key)를 바꾸지 않는다.
    let n = unsafe {
        ToUnicode(
            vk_code,
            scan,
            state.as_ptr(),
            buf.as_mut_ptr(),
            buf.len() as i32,
            4,
        )
    };
    if n == 1 {
        // 숫자·기호 키는 현재 자판이 내는 글자를 쓰되, 라틴 범위를 벗어나면 기본 글자로 돌아간다.
        if let Some(c) = char::from_u32(buf[0] as u32).filter(|c| (*c as u32) < 0x100) {
            if let Some(sym) = char_keysym(c) {
                return Some(sym);
            }
        }
    }
    // dead key 등: 키의 기본 글자로 대체한다.
    let c = unsafe { MapVirtualKeyW(vk_code, MAPVK_VK_TO_CHAR) } & 0x7FFF;
    let c = char::from_u32(c)?;
    let c = if shift {
        c
    } else {
        c.to_lowercase().next().unwrap_or(c)
    };
    char_keysym(c)
}

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == 0 {
        let target = HOOK_TARGET.load(Ordering::Relaxed) as HWND;
        if !target.is_null() && GetForegroundWindow() == target {
            let k = &*(lparam as *const KBDLLHOOKSTRUCT);
            let alt = k.flags & LLKHF_ALTDOWN != 0;
            let ctrl = GetAsyncKeyState(vk::CONTROL as i32) < 0;
            let grab = match k.vkCode {
                vk::LWIN | vk::RWIN => true,
                vk::TAB => alt,
                vk::ESCAPE => alt || ctrl,
                _ => false,
            };
            if grab {
                let up = wparam == WM_KEYUP as usize || wparam == WM_SYSKEYUP as usize;
                let extended = k.flags & LLKHF_EXTENDED != 0;
                let packed = (k.scanCode & 0xFF) | (extended as u32) << 8 | (up as u32) << 31;
                PostMessageW(target, WM_HOOK_KEY, k.vkCode as usize, packed as LPARAM);
                return 1;
            }
        }
    }
    CallNextHookEx(null_mut(), code, wparam, lparam)
}

/// 시스템 키 가로채기. 값이 사라지면 해제된다.
pub struct SystemKeyGrab {
    hook: HHOOK,
}

impl SystemKeyGrab {
    /// `target` 창이 맨 앞일 때만 Windows 키·Alt+Tab·Alt+Esc·Ctrl+Esc를 가로챈다.
    pub fn install(target: HWND) -> Option<SystemKeyGrab> {
        HOOK_TARGET.store(target as isize, Ordering::Relaxed);
        let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), hinstance(), 0) };
        if hook.is_null() {
            HOOK_TARGET.store(0, Ordering::Relaxed);
            None
        } else {
            Some(SystemKeyGrab { hook })
        }
    }
}

impl Drop for SystemKeyGrab {
    fn drop(&mut self) {
        HOOK_TARGET.store(0, Ordering::Relaxed);
        unsafe {
            UnhookWindowsHookEx(self.hook);
        }
    }
}
