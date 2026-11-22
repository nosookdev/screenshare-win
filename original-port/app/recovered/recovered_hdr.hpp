#pragma once
// Manual source recovery of canUseReferenceHDRMode at 0x10001597c.
// Objective-C session ownership is provided by the caller/adapter.
// No display, codec, network or authentication implementation is included.
namespace recovered {
struct SessionApi {
    void* (*session_view)(void*);
    bool (*connected)(void*);
    bool (*paused)(void*);
    bool (*server_hdr_available)(void*);
};
inline bool can_use_reference_hdr_mode(void* controller, const SessionApi& api) {
    void* first_view = api.session_view(controller);
    if (!api.connected(first_view) || api.paused(controller)) return false;
    void* second_view = api.session_view(controller);
    return api.server_hdr_available(second_view);
}
}
