//! Windows(또는 Wine)에서 앱 창을 자동으로 조작·촬영하는 시험 도구.
//!
//!   win_driver <창 클래스 | title=창 제목> <동작>...
//!
//! 동작(순서대로 실행):
//!   wait:밀리초            창이 나타날 때까지 기다린 뒤 추가 대기
//!   size:너비x높이         창 크기 변경
//!   shot:파일.bmp          창이 스스로 그린 내용을 BMP로 저장 (blit:… 은 화면에서 복사)
//!   idrop:경로             selftest 빌드의 앱에 파일을 끌어다 놓은 것처럼 알림
//!   ishot:파일.bmp         selftest 빌드의 앱이 자기 창을 직접 저장
//!   move:x,y  ldown:x,y  lup:x,y  rdown:x,y  rup:x,y   마우스(클라이언트 좌표)
//!   wheel:델타             휠
//!   key:가상키(16진수)     키 누름+뗌      keydown:… / keyup:…
//!   imechar:16진수         입력기가 완성한 글자 하나를 흉내
//!   rawdown:가상키,스캔    가상 키와 스캔 코드를 직접 지정(16진수). rawup:… 도 같음
//!   hookkey:가상키,스캔,뗌  가로챈 키(Win 등) 알림을 흉내(16진수, 뗌은 0/1)
//!   cmd:메뉴ID             메뉴 명령
//!   click:컨트롤ID         대화 상자 버튼 누름
//!   text:컨트롤ID=문자열   대화 상자 입력란 채움       gettext:컨트롤ID  글자 읽기
//!   combo:컨트롤ID=번호    콤보 상자 항목 선택      check:컨트롤ID  체크박스 누름
//!   close                  창 닫기

#[cfg(not(windows))]
fn main() {
    eprintln!("Windows 전용 도구입니다.");
}

#[cfg(windows)]
fn main() {
    use std::mem::{size_of, zeroed};
    use std::ptr::{null, null_mut};
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::System::DataExchange::{GlobalAddAtomW, GlobalDeleteAtom};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::MapVirtualKeyW;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    #[link(name = "user32")]
    extern "system" {
        fn PrintWindow(hwnd: HWND, hdc: HDC, flags: u32) -> BOOL;
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// `title=제목`이면 창 제목으로, 아니면 클래스 이름으로 찾는다.
    fn find(spec: &str) -> HWND {
        match spec.strip_prefix("title=") {
            Some(title) => {
                let t = wide(title);
                unsafe { FindWindowW(null(), t.as_ptr()) }
            }
            None => {
                let c = wide(spec);
                unsafe { FindWindowW(c.as_ptr(), null()) }
            }
        }
    }

    fn pair(s: &str, sep: char) -> (i32, i32) {
        let (a, b) = s.split_once(sep).expect("값 두 개가 필요합니다");
        (a.parse().unwrap(), b.parse().unwrap())
    }

    fn lp(x: i32, y: i32) -> LPARAM {
        ((y as u16 as u32) << 16 | x as u16 as u32) as LPARAM
    }

    /// mode: 0 = PrintWindow, 1 = 화면에서 복사, 2 = WM_PRINT(클라이언트 영역과 자식 컨트롤)
    unsafe fn shot(hwnd: HWND, path: &str, mode: u8) {
        let mut rc: RECT = zeroed();
        GetWindowRect(hwnd, &mut rc);
        let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
        let src = GetWindowDC(hwnd);
        let mem = CreateCompatibleDC(src);
        let mut bmi: BITMAPINFO = zeroed();
        bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w;
        bmi.bmiHeader.biHeight = h;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 24;
        let mut bits: *mut core::ffi::c_void = null_mut();
        let bmp = CreateDIBSection(src, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        let old = SelectObject(mem, bmp);
        // 화면 합성 결과가 아니라 창이 스스로 그린 내용을 받는다.
        match mode {
            2 => {
                // PRF_CLIENT | PRF_ERASEBKGND | PRF_CHILDREN
                SendMessageW(hwnd, WM_PRINT, mem as WPARAM, 0x4 | 0x8 | 0x10);
            }
            0 if PrintWindow(hwnd, mem, 0) != 0 => {}
            _ => {
                BitBlt(mem, 0, 0, w, h, src, 0, 0, SRCCOPY);
            }
        }
        GdiFlush();
        let stride = ((w * 3 + 3) / 4 * 4) as usize;
        let size = stride * h as usize;
        let data = std::slice::from_raw_parts(bits as *const u8, size);
        let mut file = Vec::with_capacity(54 + size);
        file.extend_from_slice(b"BM");
        file.extend_from_slice(&(54 + size as u32).to_le_bytes());
        file.extend_from_slice(&[0; 4]);
        file.extend_from_slice(&54u32.to_le_bytes());
        file.extend_from_slice(std::slice::from_raw_parts(
            &bmi.bmiHeader as *const _ as *const u8,
            40,
        ));
        file.extend_from_slice(data);
        std::fs::write(path, file).expect("BMP 저장");
        SelectObject(mem, old);
        DeleteObject(bmp);
        DeleteDC(mem);
        ReleaseDC(hwnd, src);
        println!("shot {path} {w}x{h}");
    }

    let mut args = std::env::args().skip(1);
    let class = args.next().expect("창 클래스가 필요합니다");
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut hwnd = find(&class);
    while hwnd.is_null() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(200));
        hwnd = find(&class);
    }
    if hwnd.is_null() {
        eprintln!("창을 찾지 못했습니다: {class}");
        std::process::exit(1);
    }
    for action in args {
        let (name, value) = action.split_once(':').unwrap_or((&action, ""));
        unsafe {
            match name {
                "wait" => std::thread::sleep(Duration::from_millis(value.parse().unwrap())),
                "size" => {
                    let (w, h) = pair(value, 'x');
                    SetWindowPos(hwnd, null_mut(), 0, 0, w, h, SWP_NOMOVE | SWP_NOZORDER);
                }
                "shot" => shot(hwnd, value, 0),
                // 화면에 실제로 그려진 내용을 그대로 복사한다.
                "blit" => shot(hwnd, value, 1),
                // 창과 자식 컨트롤에 직접 그리게 한다.
                "print" => shot(hwnd, value, 2),
                "move" | "ldown" | "lup" | "rdown" | "rup" => {
                    let (x, y) = pair(value, ',');
                    let (msg, flags) = match name {
                        "move" => (WM_MOUSEMOVE, 0usize),
                        "ldown" => (WM_LBUTTONDOWN, 1),
                        "lup" => (WM_LBUTTONUP, 0),
                        "rdown" => (WM_RBUTTONDOWN, 2),
                        _ => (WM_RBUTTONUP, 0),
                    };
                    PostMessageW(hwnd, msg, flags, lp(x, y));
                }
                "wheel" => {
                    let delta: i32 = value.parse().unwrap();
                    PostMessageW(hwnd, WM_MOUSEWHEEL, ((delta as i16 as u16 as usize) << 16) as WPARAM, 0);
                }
                "key" | "keydown" | "keyup" => {
                    let vk = u32::from_str_radix(value.trim_start_matches("0x"), 16).unwrap();
                    let scan = MapVirtualKeyW(vk, 0);
                    let down = (scan << 16 | 1) as LPARAM;
                    let up = down | (3 << 30);
                    if name != "keyup" {
                        PostMessageW(hwnd, WM_KEYDOWN, vk as WPARAM, down);
                    }
                    if name != "keydown" {
                        PostMessageW(hwnd, WM_KEYUP, vk as WPARAM, up);
                    }
                }
                // selftest 빌드의 앱이 자기 창을 직접 저장하게 한다.
                "ishot" => {
                    let w = wide(value);
                    let atom = GlobalAddAtomW(w.as_ptr());
                    SendMessageW(hwnd, WM_APP + 90, atom as WPARAM, 0);
                    GlobalDeleteAtom(atom);
                    println!("ishot {value}");
                }
                // 입력기가 완성한 글자(UTF-16 단위, 16진수)를 흉내 낸다.
                "imechar" => {
                    let unit = u32::from_str_radix(value, 16).unwrap();
                    PostMessageW(hwnd, WM_IME_CHAR, unit as WPARAM, 1);
                }
                // selftest 빌드의 앱에 파일을 끌어다 놓은 것처럼 알린다.
                "idrop" => {
                    let w = wide(value);
                    let atom = GlobalAddAtomW(w.as_ptr());
                    SendMessageW(hwnd, WM_APP + 91, atom as WPARAM, 0);
                    GlobalDeleteAtom(atom);
                }
                // rawdown:가상키,스캔코드 / rawup:… (둘 다 16진수)
                "rawdown" | "rawup" => {
                    let (vk, scan) = value.split_once(',').expect("가상키,스캔코드");
                    let vk = u32::from_str_radix(vk, 16).unwrap();
                    let scan = u32::from_str_radix(scan, 16).unwrap();
                    let down = (scan << 16 | 1) as LPARAM;
                    if name == "rawdown" {
                        PostMessageW(hwnd, WM_KEYDOWN, vk as WPARAM, down);
                    } else {
                        PostMessageW(hwnd, WM_KEYUP, vk as WPARAM, down | (3 << 30));
                    }
                }
                // 가로챈 키 알림을 흉내 낸다. hookkey:가상키,스캔코드,뗌여부(0/1) (16진수)
                "hookkey" => {
                    let parts: Vec<u32> =
                        value.split(',').map(|p| u32::from_str_radix(p, 16).unwrap()).collect();
                    let packed = (parts[1] & 0xFF) | (parts[2] << 31);
                    PostMessageW(hwnd, WM_APP + 20, parts[0] as WPARAM, packed as LPARAM);
                }
                "cmd" | "click" => {
                    PostMessageW(hwnd, WM_COMMAND, value.parse::<usize>().unwrap(), 0);
                }
                // 대화 상자의 콤보 상자 항목 선택 / 체크박스 누름.
                "combo" => {
                    let (id, index) = value.split_once('=').expect("ID=번호");
                    SendDlgItemMessageW(hwnd, id.parse().unwrap(), 0x014E, index.parse().unwrap(), 0);
                }
                // 체크 상태를 직접 지정한다(창이 맨 앞이 아니어도 동작). setcheck:ID=0|1
                "setcheck" => {
                    let (id, on) = value.split_once('=').expect("ID=0|1");
                    SendDlgItemMessageW(hwnd, id.parse().unwrap(), 0x00F1, on.parse().unwrap(), 0);
                }
                "check" => {
                    SendDlgItemMessageW(hwnd, value.parse().unwrap(), 0x00F5, 0, 0);
                }
                // 대화 상자 컨트롤의 글자를 읽어 출력한다(암호 입력란은 읽지 않는다).
                "gettext" => {
                    let mut buf = [0u16; 512];
                    let n = GetDlgItemTextW(hwnd, value.parse().unwrap(), buf.as_mut_ptr(), buf.len() as i32);
                    println!("text[{value}]={}", String::from_utf16_lossy(&buf[..n as usize]));
                }
                "text" => {
                    let (id, text) = value.split_once('=').expect("ID=문자열");
                    let w = wide(text);
                    SetDlgItemTextW(hwnd, id.parse().unwrap(), w.as_ptr());
                }
                "close" => {
                    PostMessageW(hwnd, WM_CLOSE, 0, 0);
                }
                other => {
                    eprintln!("알 수 없는 동작: {other}");
                    std::process::exit(2);
                }
            }
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}
