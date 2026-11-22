#![allow(dead_code)]
//! C ABI binding to the manually recovered Apple logic, not a VNC implementation.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RecoveredOptions {
    pub auth_method: i64,
    pub control_type: i64,
    pub hdr: i64,
    pub minimum_encryption_level: i64,
    pub no_reconnect: i64,
    pub num_virtual_displays: i64,
    pub open_in_full_screen: i64,
    pub panning_mode: i64,
    pub scaling_mode: i64,
    pub screen_quality_mode: i64,
    pub screen_quality_set: i64,
    pub selected_screen: i64,
    pub should_fallback_to_observe: i64,
    pub should_scale_screen: i64,
    pub should_share_pasteboard: i64,
    pub show_connection_progress: i64,
}

extern "C" {
    pub fn ss_recovered_abi_version() -> u32;
    pub fn ss_recovered_options_init(out: *mut RecoveredOptions);
    pub fn ss_recovered_option_apply(
        options: *mut RecoveredOptions,
        key: *const std::ffi::c_char,
        value: *const std::ffi::c_char,
        kind: i32,
    ) -> i32;
    pub fn ss_recovered_pointer_coordinates(
        has_framebuffer: i32,
        uses_avconference: i32,
        width: i64,
        height: i64,
        x: i64,
        y: i64,
        out_x: *mut u16,
        out_y: *mut u16,
    ) -> i32;
    pub fn ss_recovered_ard_key_agreement(
        generator: u16,
        prime: *const u8,
        peer: *const u8,
        bytes: u32,
        client_public: *mut u8,
        key16: *mut u8,
    ) -> i32;
    pub fn ss_recovered_pack_credentials(
        username: *const std::ffi::c_char,
        password: *const std::ffi::c_char,
        padding: *const u8,
        plain: *mut u8,
    ) -> i32;
    pub fn ss_recovered_ard_response(
        generator: u16,
        prime: *const u8,
        peer: *const u8,
        bytes: u32,
        username: *const std::ffi::c_char,
        password: *const std::ffi::c_char,
        response: *mut u8,
        capacity: u32,
    ) -> i32;
    pub fn ss_recovered_hdr_available(connected: i32, paused: i32, server_available: i32) -> i32;
}
