#include "recovered_core.h"
#include <iostream>
#include <string>
#include <sstream>
#include <vector>
#include <cstddef>
#include <cstdlib>
static std::vector<std::string>split(const std::string&s,char c){std::vector<std::string>v;std::stringstream ss(s);std::string x;while(std::getline(ss,x,c))v.push_back(x);if(!s.empty()&&s.back()==c)v.push_back("");return v;}
static std::string unhex(const std::string&s){std::string o;for(size_t i=0;i+1<s.size();i+=2)o.push_back(char(std::strtoul(s.substr(i,2).c_str(),nullptr,16)));return o;}
static int64_t& field(SSRecoveredOptions&o,size_t i){static constexpr int64_t SSRecoveredOptions::*members[]={&SSRecoveredOptions::authMethod,&SSRecoveredOptions::controlType,&SSRecoveredOptions::hdr,&SSRecoveredOptions::minimumEncryptionLevel,&SSRecoveredOptions::noReconnect,&SSRecoveredOptions::numVirtualDisplays,&SSRecoveredOptions::openInFullScreen,&SSRecoveredOptions::panningMode,&SSRecoveredOptions::scalingMode,&SSRecoveredOptions::screenQualityMode,&SSRecoveredOptions::screenQualitySet,&SSRecoveredOptions::selectedScreen,&SSRecoveredOptions::shouldFallbackToObserve,&SSRecoveredOptions::shouldScaleScreen,&SSRecoveredOptions::shouldSharePasteboard,&SSRecoveredOptions::showConnectionProgress};return o.*members[i];}
static void output(const std::string&id,SSRecoveredOptions&o){std::cout<<id<<'|';for(size_t i=0;i<sizeof(o)/sizeof(int64_t);i++){if(i)std::cout<<',';std::cout<<field(o,i);}std::cout<<'\n';}
int main(){static_assert(sizeof(SSRecoveredOptions)==16*sizeof(int64_t));std::string line;while(std::getline(std::cin,line)){auto p=split(line,'|');if(p.empty())continue;
 if(p[0]=="options"&&p.size()==6){SSRecoveredOptions o;ss_recovered_options_init(&o);auto values=split(p[5],',');if(values.size()!=16)return 2;for(size_t i=0;i<16;i++)field(o,i)=std::strtoll(values[i].c_str(),nullptr,10);auto v=unhex(p[4]);if(ss_recovered_option_apply(&o,p[2].c_str(),v.c_str(),std::atoi(p[3].c_str()))<0)return 3;output(p[1],o);}
 else if(p[0]=="coord"&&p.size()==3){auto v=split(p[2],',');if(v.size()!=6)return 4;uint16_t x=0xaaaa,y=0xbbbb;int accepted=ss_recovered_pointer_coordinates(std::atoi(v[0].c_str()),std::atoi(v[1].c_str()),std::strtoll(v[2].c_str(),nullptr,10),std::strtoll(v[3].c_str(),nullptr,10),std::strtoll(v[4].c_str(),nullptr,10),std::strtoll(v[5].c_str(),nullptr,10),&x,&y);std::cout<<p[1]<<'|'<<accepted<<','<<x<<','<<y<<'\n';}
 else return 5;
 }return 0;}
