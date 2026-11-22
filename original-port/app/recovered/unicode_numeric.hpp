#pragma once
#include <string>
#include <cstdint>
// BMP decimal-digit ranges. Foundation's tested NSString scan handles BMP Nd,
// while supplementary-plane digits in the oracle are not parsed.
namespace ss_numeric {
inline std::string normalize(const char*input){
 const unsigned char*p=reinterpret_cast<const unsigned char*>(input?input:"");std::string out;
 constexpr uint32_t starts[]={0x30,0x660,0x6f0,0x7c0,0x966,0x9e6,0xa66,0xae6,0xb66,0xbe6,0xc66,0xce6,0xd66,0xde6,0xe50,0xed0,0xf20,0x1040,0x1090,0x17e0,0x1810,0x1946,0x19d0,0x1a80,0x1a90,0x1b50,0x1bb0,0x1c40,0x1c50,0xa620,0xa8d0,0xa900,0xa9d0,0xa9f0,0xaa50,0xabf0,0xff10};
 while(*p){const unsigned char*begin=p;uint32_t cp=*p++;unsigned extra=0;
  if(cp>=0xc2&&cp<=0xdf){cp&=31;extra=1;}else if(cp>=0xe0&&cp<=0xef){cp&=15;extra=2;}else if(cp>=0xf0&&cp<=0xf4){cp&=7;extra=3;}
  bool valid=true;for(unsigned i=0;i<extra;i++){if((*p&0xc0)!=0x80){valid=false;break;}cp=(cp<<6)|(*p++&63);}if(!valid){out.append(reinterpret_cast<const char*>(begin),p-begin);break;}
  bool digit=false;for(uint32_t start:starts)if(cp>=start&&cp<start+10){out.push_back(char('0'+cp-start));digit=true;break;}if(digit)continue;
  if(cp==0x85||cp==0xa0||cp==0x1680||(cp>=0x2000&&cp<=0x200a)||cp==0x2028||cp==0x2029||cp==0x202f||cp==0x205f||cp==0x3000)out.push_back(' ');
  else out.append(reinterpret_cast<const char*>(begin),p-begin);
 }return out;
}
}
