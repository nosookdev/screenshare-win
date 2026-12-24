//! macOS 화면 공유(RFB/VNC) 서버와 통신하는 플랫폼 독립 코어.
//!
//! 공개 규격(RFC 6143)과 널리 알려진 Apple 인증 확장(보안 유형 30)을
//! 독자적으로 구현한 것이며 Apple의 코드나 리소스를 포함하지 않는다.

pub mod config;
pub mod keymap;
pub mod rfb;
pub mod scale;
pub mod transfer;
pub mod tunnel;
