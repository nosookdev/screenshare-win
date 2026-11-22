> **최신 통합 앱:** `dist/ScreenSharingPort.exe`와 `ScreenSharingPort-Win64.zip`. 인증·수신·Win32 UI 통합 및 Windows PE의 CrossOver 실행 검증을 마쳤습니다. 실제 Windows 및 실제 Mac 로그인은 미시험입니다. 아래 DLL 설명과 미완료 상태는 통합 이전 단계의 기록입니다. 최신 근거: `integration-verification/final-status.json`, 사용법: `app/README.md`.

# ScreenSharing 원본 복원 코어 — Windows 포팅 진행본

2026-11-22 · task `01a20287-a0de-71a3-a173-4851c7c97f9e`

**원본 프레임워크에서 복원한 로직을 Windows DLL로 옮긴 단계다. 완성된 원격 데스크톱 앱은 아니다.** 기존 별도 작성 중인 `windows-client/` 파일은 수정하지 않고 이 폴더에 원본 복원 모듈을 분리했다.

## 실행/빌드 산출물

- `build/ScreenSharingRecovered.dll`: Windows x64 C ABI 라이브러리. Apple 프레임워크 바이너리를 포함하지 않는다.
- `build/VerifyRecoveredWindows.exe`: DLL을 Rust FFI로 불러 **2,200개 정책/좌표 사례**를 비교하는 검증 프로그램. 화면 공유 클라이언트가 아니다. 같은 폴더에 DLL을 둔다.
- `build/ScreenSharingRecoveredProbe.exe`: 표준 입력으로 받은 벡터를 처리하는 진단 콘솔.
- `src/`: 수작업 복원 C++와 Windows CNG/네이티브 검증용 암호 API 연결 코드.
- `bindings/recovered_core.rs`: 기존 Rust 클라이언트에 연결할 C ABI 선언. 기존 클라이언트에 자동 연결되지는 않았다.
- `PROVENANCE.json`: 원본 클래스·선택자·이미지 오프셋과 수작업 복원/새 플랫폼 코드의 구분.

Windows DLL은 Windows 10/11 x64의 bcrypt/UCRT 등 시스템 구성 요소를 사용한다. MinGW 릴리스 빌드의 별도 libwinpthread 의존성은 정적으로 연결했다. Windows 실기기에서 로더/암호 API 실행은 아직 확인하지 못했다.

## 원본에서 유지한 범위

### 1. 연결 옵션 14개

`SSConnectionOptions`의 quality, control, scaled, sharePasteboard, panning, encrypt, auth, hdr, disableReconnect, selectedDisplay, numVirtualDisplays, openInFullScreen, fallBackToObserve, showConnectionProgress 처리.

문자열/NSNumber/지원하지 않는 값, 초기 상태와 이미 설정된 상태의 선택된16개 필드를 비교했다. 원본의 진단 로그·예외·ARC 부수효과 전체는 이식 범위가 아니다. 예를 들어 `quality=full`은 모드4, adaptive는3, high는5이며, 문자열 비교는 대소문자를 구분한다. `scaled=dynamic`은 scalingMode2이다. 숫자 문자열의 접두부·포화·BMP 숫자·일부 Unicode 공백도 원본 결과와 대조했다. C ABI의 값 종류/구조체는 새 플랫폼 연결 규격이며 원래 Objective-C 객체 레이아웃을 재사용한 것은 아니다. 완전한 NSString/NSNumber 구현을 제공한다는 의미도 아니다.

`authMethod` 옵션 enum과 RFB wire security type은 다른 값 체계다. 예를 들어 옵션 password=2가 실제 인증 방식으로 유형2만 지원한다는 뜻은 아니다.

### 2. 입력 좌표와 HDR 판정

`SSSession validateAndAdjustMouseCoordinatesForServer:withXOut:withYOut:`의 프레임버퍼 누락 처리, 범위 비교, Y 변환, 16비트 변환을 복원했다. AVConference 여부는 원본의 `primaryDelegate.useAVConference`에서 나온 조건이다. 프레임버퍼/델리게이트만 mock으로 제공해 **원본 메서드 자체**와 비교했다.

Win32 화면 좌표는 원본 Cocoa 좌표와 원점/배율이 다를 수 있으므로 실제 프런트엔드가 좌표계를 맞춘 뒤 API를 호출해야 한다. 이 DLL이 HWND/DPI 좌표를 자동으로 변환하지는 않는다.

이전 앱 본체에서 검증한 `canUseReferenceHDRMode`도 포함한다. HDR 디코더/렌더러를 구현했다는 뜻은 아니다.

### 3. ARD 유형30 인증 계산의 부분 이식

원본 `AuthDHClientGetModAndKey`와 `AuthenticateDHNamePassword`에서 확인한 다음 연산 순서를 유지한다.

1. 서버의 P/G/공개 값으로 DH 공개 값과 공유 값을 만든다.
2. 공유 값을 모듈러스 길이의 big-endian으로 맞추고 MD5로16바이트 키를 만든다.
3.128바이트 버퍼를 난수로 채우고 사용자 이름과 암호를 각각64바이트 영역에 최대63바이트까지 복사해 NUL로 끝낸다.
4. AES-128-ECB로128바이트를 암호화하고, 뒤에 클라이언트 공개 값을 붙인다.

Windows는 **CNG 연결 코드**를 새로 작성했다. CNG raw secret이 little-endian인 점을 원본의 big-endian MD5 입력으로 변환한다. Windows CNG DH의 지원 크기는512–4096비트·64비트 배수이므로 이 범위 밖이면 `-2`로 지원 불가를 반환한다. 원본의64–1024바이트 헤더 허용 범위를 모두 실행 가능한 것으로 취급하지 않는다. 인증 방식/암호화를 임의로 낮추는 대체 경로는 넣지 않았다.

이 단계는 인증 응답의 계산이다. 실제 네트워크 자격 증명 교환, 서버 인증 결과 처리, 로그인, 암호화된 세션 스트림, Apple 계정/IDS, 고성능/HDR/가상 디스플레이는 완료하지 않았다.

## 검증 결과

| 검증 | 결과 | 범위 |
|---|---|---|
| 원본 옵션 메서드 vs C++ | 2,016사례 일치 | 14메서드·72입력·2초기 상태 |
| 원본 좌표 메서드 vs C++ | 176사례 일치 | 프레임버퍼/AVConference/크기·경계 조건, 의존 객체 mock |
| Rust→네이티브 동적 라이브러리 | 2,200사례 통과 | 위2,192사례 + 이전 원본 HDR8사례. **Windows CNG 시험은 아님** |
| 원본 DH 함수 | 합성 상대4사례 일치 | 실제 원본 함수의 공개 값·MD5키를 독립 계산과 대조. 생성된 비밀은 보존하지 않음 |
| 새 네이티브 인증 계산 연결 코드 | DH4사례·응답20사례 통과 | Python 정수/MD5 및 별도 OpenSSL AES 복호화와 비교 |
| Windows DLL/EXE | MinGW 및 CMake 교차 빌드 성공 | PE 파일/내보내기/동적 의존성 확인 |
| Windows 실행 | 미확인 | CrossOver Z: 경로 시도는 결과 파일 없이 대기, Windows 실기기 미시험 |
| 실제 Mac 협상 | 비인증 단계 확인 | localhost5900 banner `RFB 003.889`, RFB3.8 제시 후 유형30등 확인. 로그인/화면/입력 없음 |

`verification/`에 각각의 상태와 한계를 기록했다. 원본 바이너리 내용이 바뀌지 않았는지도 `source-immutability.json`에 검증한다. 테스트 성공 수를 전체 앱 복원율로 환산하지 않는다.

## 재현

현재 Mac의 기존 공용 도구만 사용한다.

```sh
bash original-port/build.sh
python3 original-port/tests/compare_oracles.py
python3 original-port/tests/verify_crypto.py
```

Rust FFI 검증을 다시 빌드하려면 프로젝트 루트에서:

```sh
rustc --edition=2021 -C opt-level=2 -C panic=abort original-port/bindings/verify_dll.rs -L native=original-port/build -o original-port/build/VerifyRecoveredNative
rustc --edition=2021 --target x86_64-pc-windows-gnu -C linker=x86_64-w64-mingw32-gcc -C opt-level=2 -C panic=abort -C strip=symbols -C target-feature=+crt-static original-port/bindings/verify_dll.rs -L native=original-port/build -o original-port/build/VerifyRecoveredWindows.exe
```

Windows의 CMake/Visual Studio C++ 환경에서는 이 폴더를 기준으로:

```powershell
cmake -S . -B build-msvc -A x64
cmake --build build-msvc --config Release
```

MSVC 명령은 제공하는 빌드 경로이며 실제 검증한 것은 Mac→MinGW 교차 빌드와 CMake Windows 교차 빌드다. 새 도구를 자동 설치하지 않는다.

## 다음 구현 경계

원본 `RFBInitializeConnectionRef`의 컨텍스트와 `RFBAuthenticateCore`·`ReadSocketData`·`WriteSocketData`의 I/O 상태를 복원하고 Windows 소켓/동기화 연결 코드와 연결해야 한다. 이어 첫 프레임·디코더·입력·종료를 시험하고, 그 후 실제 Windows UI에 복원 모듈을 연결한다. 현재 제공된 Rust binding은 이 통합을 위한 인터페이스다.

## 1차 출처

- 로컬 원본 분석: `../framework-analysis/README.ko.md`
- [Microsoft DH key blob](https://learn.microsoft.com/en-us/windows/win32/api/bcrypt/ns-bcrypt-bcrypt_dh_key_blob)
- [Microsoft DH 키 생성 순서](https://learn.microsoft.com/en-us/windows/win32/seccrypto/diffie-hellman-keys)
- [Microsoft raw secret byte order](https://learn.microsoft.com/en-us/windows/win32/api/bcrypt/nf-bcrypt-bcryptderivekey)
- [Microsoft CNG DH 키 크기](https://learn.microsoft.com/en-us/windows/win32/api/bcrypt/nf-bcrypt-bcryptgeneratekeypair)
