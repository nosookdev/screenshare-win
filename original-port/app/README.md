# 화면 공유 포트 0.2.0 — Windows x64

`ScreenSharingPort.exe`를 Windows에서 실행하고 Mac의 주소, 사용자 이름, 암호를 입력해 연결합니다. Mac의 시스템 설정 → 일반 → 공유에서 화면 공유가 활성화되어 있어야 합니다. 암호는 실행 중 입력하며, 저장을 선택하면 Windows 자격 증명 관리자를 사용합니다.

## 구현의 출처

Apple Screen Sharing 전체 소스를 재빌드한 앱은 아닙니다. 분석한 ScreenSharing.framework의 연결 옵션 14개, 세션 포인터 좌표 정책, ARD 인증의 DH/고정 폭 MD5/128바이트 자격 증명/AES 처리 규칙을 C++로 수작업 복원하여 앱에 정적으로 연결했습니다. 의사코드는 원본 소스 텍스트가 아니며, Windows CNG·C ABI·Rust 연결 부분은 새 코드입니다. Apple 실행 파일·프레임워크·아이콘은 이 배포물에 포함하지 않았습니다.

Windows 소켓, 6종 디코더, Win32/GDI 창과 메뉴는 이 작업 폴더에 있던 별도 Rust 클라이언트의 소스를 복사하여 통합했습니다. 기존 `windows-client` 폴더는 수정하지 않았습니다. ARD 유형30 실제 전송 경로와 옵션/마우스/UI 상태가 복원 코어를 호출합니다. CNG가 지원하지 않는 DH 크기에는 같은 유형30 계산의 Rust 어댑터를 사용하며 인증 방식을 낮추지 않습니다.

## 사용

1. `ScreenSharingPort.exe`를 실행합니다. 설치나 동봉 DLL은 필요하지 않습니다.
2. 주소는 `192.168.0.10`, `Mac.local:5900`, `vnc://user@host` 형식입니다.
3. Mac 계정 인증은 사용자 이름과 암호를 입력합니다. 서버가 VNC 전용 암호를 허용했다면 사용자 이름을 비워 그 암호를 입력할 수 있습니다.
4. 보기 메뉴에서 맞춤/실제 크기/전체 화면, 관찰/제어를 전환합니다. 관찰 모드에 들어갈 때 눌린 키와 마우스 버튼을 해제합니다.
5. 연결별 보기·제어·클립보드 설정은 `%APPDATA%\ScreenSharingPort\config.json`에 저장합니다. 암호는 JSON에 쓰지 않습니다.

명령줄: `ScreenSharingPort.exe [주소] [--connect]`.
`rfbprobe.exe host:5900`는 로그인 없이 서버의 인증 방식만 조회합니다. `rfbprobe.exe host:5900 --user 사용자 --snapshot frame.png`는 암호를 별도로 입력받아 로그인 후 화면을 저장합니다.

## 지원 범위

- ARD 계정 인증(유형30), VNC 암호(유형2), 서버가 허용한 무인증. 자격 증명을 입력한 연결은 무인증으로 내려가지 않습니다.
- Raw, CopyRect, RRE, Hextile, Zlib, ZRLE; 원격 크기 변경과 커서; 풀 컬러/16비트/256색.
- 맞춤 축소, 실제 크기 스크롤, 전체 화면; 키보드/마우스/휠; 관찰/제어 전환.
- 텍스트 클립보드: 표준 RFB 송신은 Latin-1 범위만 허용합니다. 한글 등을 '?'로 바꾸지 않고 전송을 거부하며, 메뉴의 키 입력 전송을 사용할 수 있습니다. 실제 Mac의 한글 입력기/키 매핑은 실기기 확인이 필요합니다.
- 기본 Alt→Command, Win→Option. 설정에서 변경할 수 있습니다.

Apple 고성능/HDR/가상 디스플레이/Apple 계정·IDS/파일 전송/오디오/전체 스트림 암호화/Bonjour 자동 검색은 구현하지 않았습니다. 지원하지 않는 Apple URL 옵션은 연결 전에 오류로 알립니다. 표준 세션의 인증 계산과 전체 화면 스트림 암호화는 다릅니다.

## 검증 결과와 한계 — 2026-11-22

- Mac 네이티브 및 Windows PE(CrossOver) 단위25개 + 독립 모의 서버 통합8개 통과. 단위 검사에는 실제 원본 옵션·좌표 출력2192사례 대조가 포함됩니다.
- Windows PE의 실제 Win32 연결 창→복원 C++/CNG 유형30 인증→960×600 프레임→720×450 크기 변경→축소/실제 크기/전체 화면→종료 통과. 틀린 암호 거부 및 관찰 모드 중 입력 패킷 없음도 확인했습니다.
- 위 시험은 독립 합성 서버와 CrossOver 환경입니다. 보고서 그림은 앱 자체 GDI 렌더러의 합성 화면 출력이며 Windows 데스크톱 촬영물이 아닙니다.
- 실제 Windows/NucBox 실행, 실제 Mac 계정 로그인·화면·입력, DPI/키보드 후크/자격 증명 저장은 미검증입니다. 실행 가능한 빌드와 실기기 검증 완료를 구분합니다.

배포 빌드는 `selftest`를 끈 버전입니다. 별도 `ScreenSharingPort-Windows-QA.zip`은 합성 서버와 시험 전용 앱이며 일반 사용용이 아닙니다.

## 소스 빌드

현재 검증한 도구 조합은 Mac의 기존 Rust Windows GNU 타깃 + MinGW-w64입니다. 새 도구를 자동 설치하지 않았습니다. `build.rs`가 복원 C++ 정적 라이브러리와 Windows 리소스를 함께 빌드합니다. MSVC 직접 빌드는 이 통합 앱에서 검증하지 않았습니다.

프로젝트 루트에서:

```sh
cargo test --offline --manifest-path original-port/app/Cargo.toml
cargo build --offline --release --manifest-path original-port/app/Cargo.toml --target x86_64-pc-windows-gnu --bins
```

네이티브 검증용 OpenSSL 경로는 `/opt/homebrew/opt/openssl@3`입니다. Windows 실행에는 OpenSSL이 필요하지 않습니다. 오프라인 빌드는 설치된 타깃/도구 및 Cargo 캐시가 있는 환경을 전제로 합니다.

`recovered/PROVENANCE.json`은 원본 주소/메서드 대응, `../integration-verification/platform-source-baseline.json`은 복사 시점의 플랫폼 소스 SHA입니다. 통합 과정에서 자격 증명 packing helper 분리, 옵션/UI 연결, 안전한 문자열/클립보드 처리 등을 추가했습니다. `../verification/oracle-input.txt` 및 `oracle-expected.txt`는 비밀을 담지 않는 합성 입력과 원본 관측값입니다.

`--features selftest`는 앱 자체 컨트롤러/렌더러의 재현 시나리오입니다. 시험 실행 시 실제 키 입력·클립보드 동기화·전역 후크를 차단하고 고정 합성 계정만 사용합니다. 배포 바이너리에는 이 모듈이 없습니다.
