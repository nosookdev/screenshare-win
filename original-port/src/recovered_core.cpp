#include "recovered_core.h"
#include "unicode_numeric.hpp"
#include "recovered_hdr.hpp"
#include <string_view>
#include <cstring>
#include <cstdlib>
#include <cerrno>
#include <climits>
#include <cmath>
#include <limits>
namespace {
int64_t string_integer(const char*s){if(!s)return 0;auto normalized=ss_numeric::normalize(s);const char*text=normalized.c_str();char*end=nullptr;errno=0;long long v=std::strtoll(text,&end,10);if(end==text)return 0;return static_cast<int64_t>(v);}
int32_t string_int32(const char*s){auto n=string_integer(s);if(n>INT32_MAX)return INT32_MAX;if(n<INT32_MIN)return INT32_MIN;return static_cast<int32_t>(n);}
int64_t number_integer(const char*s,int kind){if(kind==1)return string_integer(s);double d=std::strtod(s?s:"",nullptr);if(!std::isfinite(d))return 0;if(d>=double(INT64_MAX))return INT64_MAX;if(d<=double(INT64_MIN))return INT64_MIN;return static_cast<int64_t>(d);}
bool number_bool(const char*s,int kind){return kind==1?string_integer(s)!=0:std::strtod(s?s:"",nullptr)!=0.0;}
bool generic_bool(const char*s,int kind){if(kind==0)return string_int32(s)!=0;if(kind==1||kind==2)return number_bool(s,kind);return false;}
std::string_view key_name(const char*k){std::string_view key=k?k:"";if(key.substr(0,7)=="option_")key.remove_prefix(7);if(!key.empty()&&key.back()==':')key.remove_suffix(1);return key;}
struct HdrState{bool connected,paused,server;};
void* hdr_view(void*p){return p;}
bool hdr_connected(void*p){return static_cast<HdrState*>(p)->connected;}
bool hdr_paused(void*p){return static_cast<HdrState*>(p)->paused;}
bool hdr_server(void*p){return static_cast<HdrState*>(p)->server;}
}
extern "C" {
uint32_t ss_recovered_abi_version(){return 1;}
void ss_recovered_options_init(SSRecoveredOptions*o){if(!o)return;std::memset(o,0,sizeof(*o));o->showConnectionProgress=1;}
int ss_recovered_option_apply(SSRecoveredOptions*o,const char*k,const char*value,int kind){if(!o||!k||kind<0||kind>3)return -1;std::string_view key=key_name(k),v=value?value:"";
 if(key=="quality"){
  if(kind==0){int n=v=="blackwhite"?1:v=="grayscale"?2:v=="adaptive"?3:v=="full"?4:v=="high"?5:0;if(n){o->screenQualityMode=n;o->screenQualitySet=1;}}
 }else if(key=="auth"){
  if(kind==0){if(v=="kerberos")o->authMethod=1;else if(v=="password")o->authMethod=2;else if(v=="ask")o->authMethod=3;}
 }else if(key=="encrypt"){
  if(kind==0){if(v=="none")o->minimumEncryptionLevel=0;else if(v=="keystrokes")o->minimumEncryptionLevel=1;else if(v=="all")o->minimumEncryptionLevel=2;}
 }else if(key=="panning"){
  if(kind==0){if(v=="edge")o->panningMode=1;else if(v=="continuous")o->panningMode=0;else if(v=="scrollers")o->panningMode=2;}
 }else if(key=="control")o->controlType=generic_bool(value,kind);
 else if(key=="scaled"){o->scalingMode=kind==0&&v=="dynamic"?2:generic_bool(value,kind);o->shouldScaleScreen=o->scalingMode==1;}
 else if(key=="sharePasteboard")o->shouldSharePasteboard=generic_bool(value,kind);
 else if(key=="hdr")o->hdr=kind==0&&v=="on"?1:kind==0&&v=="off"?0:generic_bool(value,kind);
 else if(key=="disableReconnect")o->noReconnect=generic_bool(value,kind);
 else if(key=="openInFullScreen"){if(kind<3)o->openInFullScreen=generic_bool(value,kind);}
 else if(key=="fallBackToObserve")o->shouldFallbackToObserve=generic_bool(value,kind);
 else if(key=="selectedDisplay"){if(kind==0)o->selectedScreen=string_integer(value);else if(kind==1||kind==2)o->selectedScreen=number_integer(value,kind);}
 else if(key=="numVirtualDisplays"){if(kind==0||kind==1||kind==2){int64_t n=kind==0?string_integer(value):number_integer(value,kind);if(n>=0&&n<=2)o->numVirtualDisplays=n;}}
 else if(key=="showConnectionProgress"){
  if(kind==0){int64_t n=string_integer(value);if(n>=0&&n<=1)o->showConnectionProgress=n;}
  else if(kind==1||kind==2)o->showConnectionProgress=number_bool(value,kind);
 }else return 0;
 return 1;
}
int ss_recovered_pointer_coordinates(int has,int av,int64_t w,int64_t h,int64_t x,int64_t y,uint16_t*ox,uint16_t*oy){
 if(!ox||!oy)return -1; // Adapter API validation, outside original method.
 if(!has)return 0;
 if(!av){if(x<0||x>w||y<0||y>h)return 0;y=h-y;}
 *ox=static_cast<uint16_t>(x);*oy=static_cast<uint16_t>(y);return 1;
}
int ss_recovered_hdr_available(int c,int p,int h){HdrState state{c!=0,p!=0,h!=0};recovered::SessionApi api{hdr_view,hdr_connected,hdr_paused,hdr_server};return recovered::can_use_reference_hdr_mode(&state,api);}
}
