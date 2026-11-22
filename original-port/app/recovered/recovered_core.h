#pragma once
#include <stdint.h>
#if defined(_WIN32) && defined(SS_RECOVERED_EXPORTS)
#define SS_API __declspec(dllexport)
#elif defined(_WIN32) && defined(SS_RECOVERED_IMPORTS)
#define SS_API __declspec(dllimport)
#else
#define SS_API
#endif
#ifdef __cplusplus
extern "C" {
#endif
/* Portable adapter schema; NOT the original Apple Objective-C object layout. */
typedef struct SSRecoveredOptions {
 int64_t authMethod,controlType,hdr,minimumEncryptionLevel,noReconnect;
 int64_t numVirtualDisplays,openInFullScreen,panningMode,scalingMode;
 int64_t screenQualityMode,screenQualitySet,selectedScreen;
 int64_t shouldFallbackToObserve,shouldScaleScreen,shouldSharePasteboard,showConnectionProgress;
} SSRecoveredOptions;
/* kind: 0=NSString UTF-8, 1=NSNumber signed integer, 2=NSNumber finite real, 3=unsupported/null. */
SS_API uint32_t ss_recovered_abi_version(void);
SS_API void ss_recovered_options_init(SSRecoveredOptions*);
/* 1=recognized key including ignored values, 0=unknown key, -1=bad adapter arguments. Original logging/ARC effects are excluded. */ SS_API int ss_recovered_option_apply(SSRecoveredOptions*,const char* key,const char* value,int kind);
/* Original SSSession coordinate policy. AVConference flag is obtained by the adapter. */
SS_API int ss_recovered_pointer_coordinates(int has_framebuffer,int uses_avconference,
 int64_t width,int64_t height,int64_t x,int64_t y,uint16_t*out_x,uint16_t*out_y);
SS_API int ss_recovered_hdr_available(int connected,int paused,int server_available);
/* Recovered ARD operation sequence; Windows crypto uses CNG, native validation uses OpenSSL/CommonCrypto.
 * return: 0 success, -1 invalid arguments, -2 unsupported CNG key size, -3 provider failure.
 * key_agreement is for integration/testing; caller must clear derived key after use. */
SS_API int ss_recovered_ard_key_agreement(uint16_t generator,const uint8_t*prime,const uint8_t*peer,uint32_t bytes,uint8_t*client_public,uint8_t*key16);
SS_API int ss_recovered_pack_credentials(const char*username,const char*password,const uint8_t*padding,uint8_t*plain);
SS_API int ss_recovered_ard_response(uint16_t generator,const uint8_t*prime,const uint8_t*peer,uint32_t bytes,const char*username,const char*password,uint8_t*response,uint32_t capacity);
#ifdef __cplusplus
}
#endif
