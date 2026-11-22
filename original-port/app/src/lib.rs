//! macOS 화면 공유(RFB/VNC) 서버와 통신하는 플랫폼 독립 코어.
//!
//! 공개 규격(RFC 6143)과 널리 알려진 Apple 인증 확장(보안 유형 30)을
//! 화면/전송 계층은 새 플랫폼 코드이며, 옵션·좌표·ARD 계산에는 수작업 복원 코어를 통합한다.

pub mod config;
pub mod keymap;
pub mod rfb;
pub mod scale;

pub mod recovered;
mod recovered_ffi;
