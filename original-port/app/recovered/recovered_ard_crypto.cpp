#include "recovered_core.h"
#include <vector>
#include <algorithm>
#include <cstring>
#ifdef _WIN32
#include <windows.h>
#include <bcrypt.h>
#else
#include <openssl/bn.h>
#include <openssl/rand.h>
#include <CommonCrypto/CommonCrypto.h>
#endif
// Recovered operation order: AuthDHClientGetModAndKey (text +0xfb274),
// AuthenticateDHNamePassword (+0xf64b8). Crypto providers are platform adapters.
namespace {
void clear_bytes(void*p,size_t n){volatile unsigned char*b=(volatile unsigned char*)p;while(n--)*b++=0;}
#ifdef _WIN32
struct Algorithm{BCRYPT_ALG_HANDLE h=nullptr;~Algorithm(){if(h)BCryptCloseAlgorithmProvider(h,0);}};
struct Key{BCRYPT_KEY_HANDLE h=nullptr;~Key(){if(h)BCryptDestroyKey(h);}};
struct Secret{BCRYPT_SECRET_HANDLE h=nullptr;~Secret(){if(h)BCryptDestroySecret(h);}};
bool random_bytes(unsigned char*p,size_t n){return BCryptGenRandom(nullptr,p,(ULONG)n,BCRYPT_USE_SYSTEM_PREFERRED_RNG)>=0;}
bool md5(const unsigned char*p,size_t n,unsigned char*out){Algorithm a;if(BCryptOpenAlgorithmProvider(&a.h,BCRYPT_MD5_ALGORITHM,nullptr,0)<0)return false;return BCryptHash(a.h,nullptr,0,(PUCHAR)p,(ULONG)n,out,16)>=0;}
bool aes_ecb(const unsigned char*key,const unsigned char*plain,unsigned char*out){Algorithm a;Key k;ULONG got=0;if(BCryptOpenAlgorithmProvider(&a.h,BCRYPT_AES_ALGORITHM,nullptr,0)<0)return false;if(BCryptSetProperty(a.h,BCRYPT_CHAINING_MODE,(PUCHAR)BCRYPT_CHAIN_MODE_ECB,sizeof(BCRYPT_CHAIN_MODE_ECB),0)<0)return false;if(BCryptGenerateSymmetricKey(a.h,&k.h,nullptr,0,(PUCHAR)key,16,0)<0)return false;return BCryptEncrypt(k.h,(PUCHAR)plain,128,nullptr,nullptr,0,out,128,&got,0)>=0&&got==128;}
#else
struct BigNum{BIGNUM*p=nullptr;explicit BigNum(BIGNUM*v=nullptr):p(v){}~BigNum(){BN_clear_free(p);}};
bool random_bytes(unsigned char*p,size_t n){return RAND_priv_bytes(p,(int)n)==1;}
bool md5(const unsigned char*p,size_t n,unsigned char*out){return CC_MD5(p,(CC_LONG)n,out)!=nullptr;}
bool aes_ecb(const unsigned char*key,const unsigned char*plain,unsigned char*out){size_t got=0;return CCCrypt(kCCEncrypt,kCCAlgorithmAES,kCCOptionECBMode,key,16,nullptr,plain,128,out,128,&got)==kCCSuccess&&got==128;}
#endif
}
extern "C" int ss_recovered_ard_key_agreement(uint16_t generator,const uint8_t*prime,const uint8_t*peer,uint32_t n,uint8_t*public_out,uint8_t*key_out){
 if(!prime||!peer||!public_out||!key_out||n<64||n>1024)return -1;
 std::vector<unsigned char>shared(n,0);bool ok=false;
#ifdef _WIN32
 // CNG supports 512..4096 bits, multiples of 64; report unsupported without changing negotiation.
 if(n>512||n%8)return -2;
 Algorithm a;Key local,remote;Secret secret;
 if(BCryptOpenAlgorithmProvider(&a.h,BCRYPT_DH_ALGORITHM,nullptr,0)<0)return -3;
 if(BCryptGenerateKeyPair(a.h,&local.h,n*8,0)<0)return -3;
 std::vector<unsigned char>params(sizeof(BCRYPT_DH_PARAMETER_HEADER)+2*n,0);auto*ph=(BCRYPT_DH_PARAMETER_HEADER*)params.data();ph->cbLength=(ULONG)params.size();ph->dwMagic=BCRYPT_DH_PARAMETERS_MAGIC;ph->cbKeyLength=n;
 std::memcpy(params.data()+sizeof(*ph),prime,n);params[sizeof(*ph)+2*n-2]=uint8_t(generator>>8);params[sizeof(*ph)+2*n-1]=uint8_t(generator);
 if(BCryptSetProperty(local.h,BCRYPT_DH_PARAMETERS,params.data(),(ULONG)params.size(),0)<0||BCryptFinalizeKeyPair(local.h,0)<0)return -3;
 ULONG got=0;std::vector<unsigned char>blob(sizeof(BCRYPT_DH_KEY_BLOB)+3*n);if(BCryptExportKey(local.h,nullptr,BCRYPT_DH_PUBLIC_BLOB,blob.data(),(ULONG)blob.size(),&got,0)<0||got!=blob.size())return -3;
 std::memcpy(public_out,blob.data()+sizeof(BCRYPT_DH_KEY_BLOB)+2*n,n);std::memcpy(blob.data()+sizeof(BCRYPT_DH_KEY_BLOB)+2*n,peer,n);
 if(BCryptImportKeyPair(a.h,nullptr,BCRYPT_DH_PUBLIC_BLOB,&remote.h,blob.data(),(ULONG)blob.size(),0)<0||BCryptSecretAgreement(local.h,remote.h,&secret.h,0)<0)return -3;
 std::vector<unsigned char>little(n,0);if(BCryptDeriveKey(secret.h,BCRYPT_KDF_RAW_SECRET,nullptr,little.data(),n,&got,0)<0||got>n)return -3;
 // CNG RAW_SECRET is little endian; Apple hashes a modulus-sized big-endian value.
 std::reverse_copy(little.begin(),little.begin()+got,shared.end()-got);clear_bytes(little.data(),little.size());ok=true;
#else
 BigNum p(BN_bin2bn(prime,n,nullptr)),g(BN_new()),y(BN_bin2bn(peer,n,nullptr)),x(BN_new()),pub(BN_new()),s(BN_new());BN_CTX*ctx=BN_CTX_new();std::vector<unsigned char>private_bytes(2*n);
 if(p.p&&g.p&&y.p&&x.p&&pub.p&&s.p&&ctx&&random_bytes(private_bytes.data(),private_bytes.size())&&BN_bin2bn(private_bytes.data(),(int)private_bytes.size(),x.p)&&BN_set_word(g.p,generator)==1&&BN_mod_exp(pub.p,g.p,x.p,p.p,ctx)==1&&BN_mod_exp(s.p,y.p,x.p,p.p,ctx)==1&&BN_bn2binpad(pub.p,public_out,n)==(int)n&&BN_bn2binpad(s.p,shared.data(),n)==(int)n)ok=true;
 clear_bytes(private_bytes.data(),private_bytes.size());BN_CTX_free(ctx);
#endif
 if(ok)ok=md5(shared.data(),shared.size(),key_out);clear_bytes(shared.data(),shared.size());return ok?0:-3;
}
extern "C" int ss_recovered_pack_credentials(const char*username,const char*password,const uint8_t*padding,uint8_t*plain){
 if(!username||!password||!padding||!plain)return -1;
 if(padding!=plain)std::memcpy(plain,padding,128);
 const size_t u=std::min<size_t>(std::strlen(username),63),p=std::min<size_t>(std::strlen(password),63);
 std::memcpy(plain,username,u);plain[u]=0;std::memcpy(plain+64,password,p);plain[64+p]=0;return 0;
}
extern "C" int ss_recovered_ard_response(uint16_t generator,const uint8_t*prime,const uint8_t*peer,uint32_t n,const char*username,const char*password,uint8_t*out,uint32_t capacity){
 if(!out||!username||!password||n<64||n>1024||capacity<n+128)return -1;
 unsigned char key[16]={0},plain[128];int code=ss_recovered_ard_key_agreement(generator,prime,peer,n,out+128,key);if(code)return code;
 if(!random_bytes(plain,sizeof(plain))){clear_bytes(key,sizeof(key));return -3;}
 ss_recovered_pack_credentials(username,password,plain,plain);
 bool ok=aes_ecb(key,plain,out);clear_bytes(key,sizeof(key));clear_bytes(plain,sizeof(plain));return ok?0:-3;
}
