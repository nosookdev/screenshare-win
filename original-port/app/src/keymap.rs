//! Windows 가상 키 → X11 키심(keysym) 변환 규칙.
//!
//! 순수 데이터 변환이라 Windows 밖에서도 시험할 수 있다.

pub mod keysym {
    pub const BACKSPACE: u32 = 0xff08;
    pub const TAB: u32 = 0xff09;
    pub const RETURN: u32 = 0xff0d;
    pub const PAUSE: u32 = 0xff13;
    pub const SCROLL_LOCK: u32 = 0xff14;
    pub const ESCAPE: u32 = 0xff1b;
    pub const HOME: u32 = 0xff50;
    pub const LEFT: u32 = 0xff51;
    pub const UP: u32 = 0xff52;
    pub const RIGHT: u32 = 0xff53;
    pub const DOWN: u32 = 0xff54;
    pub const PAGE_UP: u32 = 0xff55;
    pub const PAGE_DOWN: u32 = 0xff56;
    pub const END: u32 = 0xff57;
    pub const PRINT: u32 = 0xff61;
    pub const INSERT: u32 = 0xff63;
    pub const MENU: u32 = 0xff67;
    pub const NUM_LOCK: u32 = 0xff7f;
    pub const KP_ENTER: u32 = 0xff8d;
    pub const KP_MULTIPLY: u32 = 0xffaa;
    pub const KP_ADD: u32 = 0xffab;
    pub const KP_SUBTRACT: u32 = 0xffad;
    pub const KP_DECIMAL: u32 = 0xffae;
    pub const KP_DIVIDE: u32 = 0xffaf;
    pub const KP_0: u32 = 0xffb0;
    pub const F1: u32 = 0xffbe;
    pub const SHIFT_L: u32 = 0xffe1;
    pub const SHIFT_R: u32 = 0xffe2;
    pub const CONTROL_L: u32 = 0xffe3;
    pub const CONTROL_R: u32 = 0xffe4;
    pub const META_L: u32 = 0xffe7;
    pub const META_R: u32 = 0xffe8;
    pub const ALT_L: u32 = 0xffe9;
    pub const ALT_R: u32 = 0xffea;
    pub const SUPER_L: u32 = 0xffeb;
    pub const SUPER_R: u32 = 0xffec;
    pub const DELETE: u32 = 0xffff;
    pub const SPACE: u32 = 0x20;
}

/// Windows 가상 키 코드(필요한 것만).
pub mod vk {
    pub const BACK: u32 = 0x08;
    pub const TAB: u32 = 0x09;
    pub const CLEAR: u32 = 0x0C;
    pub const RETURN: u32 = 0x0D;
    pub const SHIFT: u32 = 0x10;
    pub const CONTROL: u32 = 0x11;
    pub const MENU: u32 = 0x12;
    pub const PAUSE: u32 = 0x13;
    pub const CAPITAL: u32 = 0x14;
    pub const HANGUL: u32 = 0x15;
    pub const HANJA: u32 = 0x19;
    pub const ESCAPE: u32 = 0x1B;
    pub const SPACE: u32 = 0x20;
    pub const PRIOR: u32 = 0x21;
    pub const NEXT: u32 = 0x22;
    pub const END: u32 = 0x23;
    pub const HOME: u32 = 0x24;
    pub const LEFT: u32 = 0x25;
    pub const UP: u32 = 0x26;
    pub const RIGHT: u32 = 0x27;
    pub const DOWN: u32 = 0x28;
    pub const SNAPSHOT: u32 = 0x2C;
    pub const INSERT: u32 = 0x2D;
    pub const DELETE: u32 = 0x2E;
    pub const LWIN: u32 = 0x5B;
    pub const RWIN: u32 = 0x5C;
    pub const APPS: u32 = 0x5D;
    pub const NUMPAD0: u32 = 0x60;
    pub const NUMPAD9: u32 = 0x69;
    pub const MULTIPLY: u32 = 0x6A;
    pub const ADD: u32 = 0x6B;
    pub const SUBTRACT: u32 = 0x6D;
    pub const DECIMAL: u32 = 0x6E;
    pub const DIVIDE: u32 = 0x6F;
    pub const F1: u32 = 0x70;
    pub const F24: u32 = 0x87;
    pub const NUMLOCK: u32 = 0x90;
    pub const SCROLL: u32 = 0x91;
    pub const LSHIFT: u32 = 0xA0;
    pub const RSHIFT: u32 = 0xA1;
    pub const LCONTROL: u32 = 0xA2;
    pub const RCONTROL: u32 = 0xA3;
    pub const LMENU: u32 = 0xA4;
    pub const RMENU: u32 = 0xA5;
    pub const PROCESSKEY: u32 = 0xE5;
}

/// PC 키보드의 Alt/Win 키를 Mac의 어느 수정 키로 보낼지.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModifierLayout {
    /// Alt → Command, Win → Option (Mac 키보드와 같은 자리 배치).
    AltIsCommand,
    /// Win → Command, Alt → Option (PC 키보드를 Mac에 꽂았을 때의 기본 배치).
    WinIsCommand,
}

/// Mac 서버가 Command/Option으로 받아들이는 키심.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MacModifiers {
    pub command: u32,
    pub option: u32,
}

impl Default for MacModifiers {
    fn default() -> Self {
        // macOS 화면 공유 서버는 Alt를 Command로, Meta를 Option으로 해석한다.
        MacModifiers {
            command: keysym::ALT_L,
            option: keysym::META_L,
        }
    }
}

/// 수정 키(좌우가 구분된 가상 키)의 키심. 수정 키가 아니면 `None`.
pub fn modifier_keysym(vk_code: u32, layout: ModifierLayout, mac: MacModifiers) -> Option<u32> {
    let (alt, win) = match layout {
        ModifierLayout::AltIsCommand => (mac.command, mac.option),
        ModifierLayout::WinIsCommand => (mac.option, mac.command),
    };
    Some(match vk_code {
        vk::LSHIFT | vk::SHIFT => keysym::SHIFT_L,
        vk::RSHIFT => keysym::SHIFT_R,
        vk::LCONTROL | vk::CONTROL => keysym::CONTROL_L,
        vk::RCONTROL => keysym::CONTROL_R,
        vk::LMENU | vk::RMENU | vk::MENU => alt,
        vk::LWIN | vk::RWIN => win,
        _ => return None,
    })
}

/// 문자를 만들지 않는 키의 키심. `extended`는 확장 키 플래그(lParam 비트 24).
pub fn special_keysym(vk_code: u32, extended: bool) -> Option<u32> {
    use keysym as k;
    Some(match vk_code {
        vk::BACK => k::BACKSPACE,
        vk::TAB => k::TAB,
        vk::RETURN => {
            if extended {
                k::KP_ENTER
            } else {
                k::RETURN
            }
        }
        vk::ESCAPE => k::ESCAPE,
        vk::SPACE => k::SPACE,
        vk::PAUSE => k::PAUSE,
        vk::SCROLL => k::SCROLL_LOCK,
        vk::SNAPSHOT => k::PRINT,
        vk::APPS => k::MENU,
        vk::NUMLOCK => k::NUM_LOCK,
        // 숫자 패드의 탐색 키(NumLock 꺼짐)는 확장 플래그가 없다. 같은 동작으로 보낸다.
        vk::PRIOR => k::PAGE_UP,
        vk::NEXT => k::PAGE_DOWN,
        vk::END => k::END,
        vk::HOME => k::HOME,
        vk::LEFT => k::LEFT,
        vk::UP => k::UP,
        vk::RIGHT => k::RIGHT,
        vk::DOWN => k::DOWN,
        vk::INSERT => k::INSERT,
        vk::DELETE => k::DELETE,
        vk::CLEAR => k::NUM_LOCK,
        vk::NUMPAD0..=vk::NUMPAD9 => k::KP_0 + (vk_code - vk::NUMPAD0),
        vk::MULTIPLY => k::KP_MULTIPLY,
        vk::ADD => k::KP_ADD,
        vk::SUBTRACT => k::KP_SUBTRACT,
        vk::DECIMAL => k::KP_DECIMAL,
        vk::DIVIDE => k::KP_DIVIDE,
        vk::F1..=vk::F24 => k::F1 + (vk_code - vk::F1),
        _ => return None,
    })
}

/// 유니코드 문자의 키심. 제어 문자는 `None`.
pub fn char_keysym(c: char) -> Option<u32> {
    let cp = c as u32;
    match cp {
        0x20..=0x7e | 0xa0..=0xff => Some(cp),
        0..=0x1f | 0x7f..=0x9f => None,
        _ => Some(0x0100_0000 | cp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modifier_layouts() {
        let mac = MacModifiers::default();
        assert_eq!(
            modifier_keysym(vk::LMENU, ModifierLayout::AltIsCommand, mac),
            Some(keysym::ALT_L)
        );
        assert_eq!(
            modifier_keysym(vk::LWIN, ModifierLayout::AltIsCommand, mac),
            Some(keysym::META_L)
        );
        assert_eq!(
            modifier_keysym(vk::LWIN, ModifierLayout::WinIsCommand, mac),
            Some(keysym::ALT_L)
        );
        assert_eq!(
            modifier_keysym(vk::RMENU, ModifierLayout::WinIsCommand, mac),
            Some(keysym::META_L)
        );
        assert_eq!(
            modifier_keysym(0x41, ModifierLayout::AltIsCommand, mac),
            None
        );
    }

    #[test]
    fn special_keys() {
        assert_eq!(special_keysym(vk::RETURN, false), Some(keysym::RETURN));
        assert_eq!(special_keysym(vk::RETURN, true), Some(keysym::KP_ENTER));
        assert_eq!(special_keysym(vk::F1 + 11, false), Some(0xffc9));
        assert_eq!(special_keysym(vk::NUMPAD0 + 5, false), Some(0xffb5));
        assert_eq!(special_keysym(0x41, false), None);
    }

    #[test]
    fn characters() {
        assert_eq!(char_keysym('a'), Some(0x61));
        assert_eq!(char_keysym('é'), Some(0xe9));
        assert_eq!(char_keysym('한'), Some(0x0100_0000 | 0xD55C));
        assert_eq!(char_keysym('\n'), None);
    }
}
