//! 자동 시험 전용(`--features selftest`): 창이 자기 내용을 BMP로 저장한다.
//!
//! Wine에서는 다른 프로세스가 창 내용을 읽을 수 없어서, 시험 도구가 보낸
//! 메시지를 받아 창 스스로 그린 결과를 파일로 남긴다. 배포용 빌드에는 들어가지 않는다.

use std::mem::{size_of, zeroed};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{HWND, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, SelectObject,
    BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS,
};
use windows_sys::Win32::System::DataExchange::GlobalGetAtomNameW;
use windows_sys::Win32::UI::WindowsAndMessaging::{GetClientRect, SendMessageW, WM_APP, WM_PRINT};

use super::from_wide;

/// wParam = 저장할 파일 경로를 담은 전역 아톰.
pub const WM_SELFTEST_SHOT: u32 = WM_APP + 90;
/// wParam = 끌어다 놓은 것으로 칠 파일 경로를 담은 전역 아톰.
pub const WM_SELFTEST_DROP: u32 = WM_APP + 91;

/// 전역 아톰에 담긴 문자열.
pub unsafe fn atom_text(wparam: WPARAM) -> Option<String> {
    let mut name = [0u16; 260];
    let n = GlobalGetAtomNameW(wparam as u16, name.as_mut_ptr(), name.len() as i32);
    (n > 0).then(|| from_wide(&name))
}

pub unsafe fn shot(hwnd: HWND, wparam: WPARAM) {
    let mut name = [0u16; 260];
    let n = GlobalGetAtomNameW(wparam as u16, name.as_mut_ptr(), name.len() as i32);
    if n == 0 {
        return;
    }
    let path = from_wide(&name);
    let mut rc: RECT = zeroed();
    GetClientRect(hwnd, &mut rc);
    let (w, h) = ((rc.right - rc.left).max(1), (rc.bottom - rc.top).max(1));
    let mem = CreateCompatibleDC(null_mut());
    let mut bmi: BITMAPINFO = zeroed();
    bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = w;
    bmi.bmiHeader.biHeight = h;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 24;
    let mut bits: *mut core::ffi::c_void = null_mut();
    let bmp = CreateDIBSection(mem, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if bmp.is_null() {
        DeleteDC(mem);
        return;
    }
    let old = SelectObject(mem, bmp);
    // PRF_CLIENT | PRF_ERASEBKGND | PRF_CHILDREN
    SendMessageW(hwnd, WM_PRINT, mem as WPARAM, 0x4 | 0x8 | 0x10);
    GdiFlush();
    let stride = ((w * 3 + 3) / 4 * 4) as usize;
    let size = stride * h as usize;
    let mut file = Vec::with_capacity(54 + size);
    file.extend_from_slice(b"BM");
    file.extend_from_slice(&(54 + size as u32).to_le_bytes());
    file.extend_from_slice(&[0; 4]);
    file.extend_from_slice(&54u32.to_le_bytes());
    file.extend_from_slice(std::slice::from_raw_parts(&bmi.bmiHeader as *const _ as *const u8, 40));
    file.extend_from_slice(std::slice::from_raw_parts(bits as *const u8, size));
    let _ = std::fs::write(path, file);
    SelectObject(mem, old);
    DeleteObject(bmp);
    DeleteDC(mem);
}
