# 화면 공유 for Windows

> **원본 복원 로직 통합 앱:** 이번 별도 개발 결과는 [original-port](original-port/README.md)에 있습니다. [ScreenSharingPort-Win64.zip](original-port/ScreenSharingPort-Win64.zip)과 [상세 기획서](docs/Screen-Sharing-상세기획서.html)를 함께 제공합니다. 아래 설명은 기존 독립 구현 `ScreenShare.exe`에 관한 내용입니다.

Windows에서 Mac의 **화면 공유**(시스템 설정 → 일반 → 공유 → 화면 공유)에 접속하는 클라이언트입니다.

macOS 기본 앱 `Screen Sharing.app`을 그대로 옮긴 것이 아닙니다. 그 앱은 AppKit·SwiftUI와 Apple 비공개 프레임워크에 묶여 있어 Windows로 재컴파일할 수 없습니다. 이 프로그램은 같은 역할을 하도록 **공개 규격(RFB/VNC, RFC 6143)과 macOS 계정 인증 방식을 새로 구현한 별도 프로그램**이며, Apple의 코드·아이콘·리소스는 들어 있지 않습니다.

- 실행 파일: [dist/ScreenShare.exe](dist/ScreenShare.exe) (Windows 10/11 64비트, 설치 불필요, 약 0.7MB)
- 언어: Rust, 화면은 Win32 API 직접 사용

## 사용법

1. Mac에서 **화면 공유**를 켭니다.
2. Windows에서 `ScreenShare.exe`를 실행합니다.
3. **연결 대상**에 Mac의 주소를 넣습니다. 예: `192.168.0.10`, `mac-mini.local`, `주소:포트`, `vnc://사용자@주소`
4. **사용자 이름**과 **암호**에 Mac 로그인 계정을 넣고 **연결**을 누릅니다.
   - Mac에서 "VNC 뷰어가 암호로 화면을 제어할 수 있음"을 켰다면, 사용자 이름을 비우고 그 암호만 넣어도 됩니다.
5. 접속했던 대상은 **최근 연결**에 남습니다. 암호는 체크했을 때만 Windows 자격 증명 관리자에 저장되고, 설정 파일에는 쓰지 않습니다.

명령줄: `ScreenShare.exe [주소] [--connect]` — 주소를 미리 채우고, `--connect`가 있으면 바로 연결합니다.

## 기능

| 구분 | 내용 |
| --- | --- |
| 인증 | macOS 계정(보안 유형 30), VNC 암호(유형 2), 인증 없음 |
| 화면 | ZRLE·Zlib·Hextile·RRE·CopyRect·Raw, 원격 해상도 변경 추종 |
| 보기 | 창 크기에 맞춤(영역 평균 축소) / 실제 크기(스크롤) / 전체 화면(`Ctrl+Alt+Enter`) |
| 품질 | 풀 컬러 / 16비트 / 256색, 압축 없는 호환 모드 |
| 입력 | 키보드, 마우스 3버튼, 세로·가로 휠(속도 조절) |
| 모드 | 제어 모드 / 관찰 모드(입력을 보내지 않음) |
| 클립보드 | 글자 자동 동기화(SSH 연결 사용), 직접 보내기, 키 입력으로 보내기 |
| 파일 전송 | Windows → Mac(끌어다 놓기·파일 선택), Mac → Windows(Finder에서 선택한 항목 가져오기) |
| 키 보내기 | Spotlight, 앱 전환, Mission Control, 입력 소스 전환, 강제 종료, 화면 잠금 |

### 글자 복사·붙여넣기

macOS의 화면 공유 서버는 Apple 클라이언트가 아니면 클립보드를 주고받지 않습니다. 그래서 파일 전송과 같은 **원격 로그인**(SSH) 연결을 하나 열어 두고 클립보드를 중계합니다. Mac에 설치할 것은 없고 내용은 암호화됩니다.

- Windows에서 복사한 글은 Mac에서 Alt+V(Command+V)로, Mac에서 복사한 글은 Windows에서 Ctrl+V로 붙여넣습니다.
- 조건은 파일 전송과 같습니다: Mac의 원격 로그인이 켜져 있고, Mac 계정(짧은 이름)과 암호로 연결했어야 합니다.
- 연결하지 못하면 세션 시작 때 한 번 안내가 뜨고, 화면과 입력은 그대로 쓸 수 있습니다. 메뉴 [편집] → [클립보드 자동 동기화]를 껐다 켜면 다시 시도합니다.
- 글자만 됩니다(그림·파일은 안 됨). Mac 쪽 변화는 0.7초 간격으로 확인하므로 복사 직후 잠깐의 지연이 있습니다. 1MB까지 주고받습니다.
- 같은 두 장비 사이에 클립보드를 공유하는 다른 프로그램을 함께 켜면 서로 내용을 주고받으며 꼬일 수 있습니다. 하나만 쓰세요.

### 파일 전송

Mac의 **원격 로그인**(SSH)과 Windows에 기본으로 들어 있는 OpenSSH `scp`를 씁니다. Mac에 설치할 것은 없고, 전송 내용은 암호화됩니다.

준비

- Mac: 시스템 설정 → 일반 → 공유 → **원격 로그인**이 켜져 있어야 합니다.
- Windows: OpenSSH 클라이언트가 있어야 합니다(Windows 10/11에 기본 포함. 없으면 설정 → 시스템 → 선택적 기능에서 추가).
- 화면 공유에 **Mac 계정(사용자 이름과 암호)**으로 연결해야 합니다. 같은 계정으로 파일을 주고받습니다. 사용자 이름은 계정의 짧은 이름(홈 폴더 이름)이어야 합니다.

쓰는 법

- **Windows → Mac**: 파일이나 폴더를 세션 창에 끌어다 놓거나, 메뉴 [파일] → [파일을 Mac으로 보내기...]. Mac의 `다운로드` 폴더에 들어갑니다.
- **Mac → Windows**: 원격 화면의 Finder에서 파일이나 폴더를 선택한 뒤, 메뉴 [파일] → [Mac에서 선택한 항목 가져오기]. Windows의 `다운로드` 폴더에 들어갑니다.
- 진행 상태는 세션 창 제목에 표시됩니다. 받기가 끝나면 탐색기가 받은 파일을 선택한 채로 열리고, 보내기가 끝나면 안내 상자가 뜹니다.
- 실패 원인을 확인하려면 메뉴 [도움말] → [파일 전송 기록 열기]. 실행한 명령과 결과가 `%APPDATA%\ScreenShareWin\transfer.log`에 남습니다(암호는 기록하지 않음).

알아둘 점

- Mac은 한글 파일 이름을 자모를 풀어서 저장합니다. 받은 파일은 Windows에서 정상으로 보이도록 이름을 합친 형태로 바꿉니다(ㄲㅓㄲㅡㄹ → 꺼끌).
- 진행률(%)은 표시하지 않습니다. 큰 파일은 제목의 "보내는 중…"이 "보냈습니다"로 바뀔 때까지 기다리세요.
- "선택한 항목 가져오기"는 Finder의 경로 이름 복사(Option+Command+C)를 대신 눌러 경로를 알아냅니다. 그래서 Mac 클립보드가 그 경로로 바뀝니다.
- 경로는 먼저 화면 공유의 클립보드 전달로 기다리고(2.5초), 오지 않으면 SSH로 Mac 클립보드를 직접 읽습니다. 실제 Mac에서 경로 복사는 되는데 클립보드 전달이 제때 오지 않는 경우가 확인되어 넣은 대비책입니다.
- 처음 접속하는 Mac의 SSH 키는 자동으로 받아 적고(`사용자 폴더\.ssh\known_hosts`), 나중에 같은 주소의 키가 달라지면 전송을 거부합니다.
- 암호는 저장하지 않고, 전송하는 동안만 `scp` 프로세스의 환경 변수로 넘깁니다.

### 키 대응

| Windows 키보드 | Mac에서 |
| --- | --- |
| Alt | Command (기본값) |
| Win | Option (기본값) |
| Ctrl / Shift | Control / Shift |
| 한/영 | Windows 입력기의 한/영 전환 (Mac으로 보내지 않음) |

- 설정에서 `Win → Command, Alt → Option`으로 바꿀 수 있습니다.
- 한글은 **Windows 입력기**가 조합하고, 완성된 글자를 Mac으로 보냅니다. macOS 화면 공유 서버는 받은 글자 키를 Mac 입력기에 넘기지 않고 그대로 입력하기 때문에, Mac의 입력 소스를 한글로 바꿔도 영문만 들어갑니다. 그래서 Mac 쪽 입력 소스는 영문(ABC)으로 두고 Windows에서 한/영을 전환하세요.
- 조합 중인 글자는 마우스 포인터 근처의 작은 입력기 창에 보이고, 글자가 완성되면 Mac에 입력됩니다(한 글자 늦게 나타납니다).
- 영문 상태에서는 글자 키가 자판 위치 기준 영문자로 전달됩니다.
- "Windows 키와 Alt+Tab을 Mac으로 보내기"를 켜면(기본값) 세션 창이 맨 앞일 때 Win 키, Alt+Tab, Alt+Esc, Ctrl+Esc를 Windows가 아닌 Mac으로 보냅니다. 이를 위해 저수준 키보드 후크를 쓰므로 일부 보안 프로그램이 경고할 수 있습니다. 싫다면 설정에서 끄세요.
- Windows 입력기가 한글 상태여도 Command·Option·Control을 누른 채 누르는 키는 단축키로 바로 전달됩니다(예: 한글 상태에서 Command+V).
- CapsLock은 보내지 않고, Windows의 CapsLock 상태로 대소문자를 정합니다.

### 설정을 바꾸는 곳

연결 창의 [설정...] 단추, 또는 연결된 뒤 세션 창의 메뉴 [연결] → [설정...]에서 같은 설정 창을 엽니다. 연결 중에 바꾼 값은 바로 적용되고 저장됩니다. 품질과 전송 방식만 다음 연결부터 적용됩니다.

### 설정 파일

`%APPDATA%\ScreenShareWin\config.json`. 화면에 없는 고급 항목:

- `local_ime`: 한글을 Windows 입력기로 조합(기본 `true`, 설정 창에도 있음). `false`면 입력기를 끄고 한/영 키를 Control+Space로 보내는 이전 방식.
- `wheel_speed`: 휠 한 칸에 보낼 스크롤 횟수(1~50, 기본 5). 설정 창의 "휠 속도"가 2/5/10/20/40 중에서 고르며, 그 사이 값을 쓰려면 여기에 직접 적습니다.
- `download_keep_dates`: Mac에서 받은 파일에 원본의 수정한 날짜를 유지(기본 `false`. 받은 시각으로 저장되어 날짜순으로 정렬된 다운로드 폴더의 맨 위에 보임). 보낼 때는 항상 원본 날짜를 유지합니다.
- `upload_folder`: 보낸 파일을 받을 Mac 폴더(기본 `Downloads`, 홈 폴더 기준). `ssh_port`: SSH 포트(기본 22). `ssh_user`: 파일 전송에 쓸 계정의 짧은 이름(비우면 로그인한 이름).
- `remote_cursor`: 원격 커서 모양을 로컬 커서로 표시(기본 `true`). 커서가 이상하면 `false`.
- `keysym_command`, `keysym_option`: Mac이 Command/Option으로 해석하는 키 코드. 기본값은 Alt_L(65513)/Meta_L(65511).

## 빌드

macOS에서 교차 빌드합니다. Windows에서 직접 빌드하려면 MinGW(`windres` 포함) 환경이 필요합니다. `windres`가 없으면 아이콘·매니페스트 없이 빌드됩니다.

```sh
rustup target add x86_64-pc-windows-gnu      # 한 번만
brew install mingw-w64                        # 한 번만
cargo build --release --target x86_64-pc-windows-gnu --bin ScreenShare
cp target/x86_64-pc-windows-gnu/release/ScreenShare.exe dist/
```

아이콘은 `python3 tools/make_icon.py res/app.ico`로 다시 만들 수 있습니다.

버전은 `Cargo.toml`의 `version` 한 곳에서 정합니다. 연결 창과 세션 창의 제목 표시줄, 설정 창 아래, 도움말의 정보, exe 속성에 같은 값이 표시되므로 exe를 새로 만들 때마다 올려 주세요.

## 시험

```sh
cargo test                                   # 단위 32개 + 모의 서버 통합 8개
cargo run --bin rfbprobe -- <주소>            # 서버가 제시하는 인증 방식 조회(로그인 시도 없음)
cargo run --bin rfbprobe -- <주소> --user <Mac 사용자> --snapshot out.png   # 실제 로그인 후 화면 한 장 저장
cargo run --example mock_server -- 5999      # 인증 없는 시험용 서버(받은 입력을 출력)
```

`rfbprobe --snapshot`은 암호를 실행 중에 물어봅니다(환경 변수 `RFB_PASSWORD`도 가능). Windows가 없어도 Mac에서 실제 서버와의 인증·화면 수신을 확인할 수 있습니다.

`examples/win_driver.rs`와 `--features selftest` 빌드는 Wine/Windows에서 창을 자동 조작·촬영하는 시험용이며 배포용 exe에는 포함되지 않습니다.

## 확인된 것과 확인되지 않은 것

2026-11-22 기준.

**확인됨**

- 이 Mac(macOS 27.2.1)의 화면 공유 서버가 `RFB 003.889`와 인증 유형 `[30, 33, 36, 31, 32, 2, 35]`를 제시하며, 이 클라이언트가 그중 30과 2를 지원함.
- 모의 서버 통합 테스트: 두 인증 방식의 성공·실패, 여섯 가지 인코딩, 세 가지 색상 깊이, 커서, 해상도 변경, 손상된 데이터 거부.
- CrossOver(Wine)에서 실행: 연결 → 화면 표시(맞춤·실제 크기·전체 화면) → 키·마우스 전송 → 해상도 변경 → 연결 끊김 안내 → 연결 창 복귀 → 설정 저장.
- 실제 Windows 11(3840×2160, 배율 125%)에서 실제 Mac으로:
  - 보안 경고 없이 실행, 연결 창과 설정 창의 한글이 잘리거나 겹치지 않음.
  - 실제 Mac 계정으로 로그인, 원격 화면 색상·갱신 정상, 원격 커서 표시, 맞춤·실제 크기·전체 화면 전환과 복원.
  - 실제 키 입력으로 영문 입력, 한/영 전환 후 한글 입력("한글 입력", 쌍자음 "아빠").
  - Alt가 Command로 동작(Alt+A 전체 선택, Alt+C 복사). 키 보내기의 Control+Space로 Mac 입력 소스 전환.
  - Mac → Windows 가져오기(0.1.9, share-mk를 끈 상태): Finder에서 선택한 2,029바이트 파일이 Windows 다운로드 폴더에 같은 크기, 합쳐진 한글 이름으로 도착. Windows의 OpenSSH 9.5에서 암호 전달 방식(askpass)이 동작함도 확인.

**확인되지 않음**

- 글자 클립보드(0.1.12의 SSH 방식). Mac에서 돌리는 중계 스크립트는 이 Mac에서 직접 실행해 양방향 동작과 종료 시 정리를 확인했고, 앱 쪽은 Wine에서 가짜 `ssh`로 양방향 흐름을 확인했다. 실제 Windows OpenSSH와 실제 Mac을 이은 상태로는 아직 확인 전. (그 전의 표준 VNC 방식은 실제 Mac에서 동작하지 않았다.)
- Alt+V 붙여넣기(위 문제의 영향을 받았음), 마우스 휠, Windows 키 가로채기, 자격 증명 관리자 저장, 100%·150% 배율.
- 실제 로그인에 쓰인 인증 유형이 30(계정)인지 2(VNC 암호)인지.

- Windows → Mac 보내기. 실제 Windows OpenSSH와 실제 Mac 사이에서는 아직 확인 전(Wine에서 가짜 `scp`로 흐름만 확인).

**알려진 한계**

- 조합 중인 한글은 Mac의 글자 입력 위치가 아니라 마지막으로 마우스를 클릭한 곳 근처에 보입니다(Mac의 입력 위치를 알 방법이 없음).

## 지원하지 않는 것

Apple 전용 기능은 공개 규격이 없어 구현하지 않았습니다: 고성능 모드, Apple 방식의 파일 끌어 넣기(대신 위의 SSH 방식을 씀), 오디오, 가상 디스플레이, Apple 계정으로 연결, 화면 잠금(커튼) 모드. Bonjour 자동 검색도 없습니다. 연결은 암호화되지 않으므로(로그인 암호만 보호됨) 외부망에서는 VPN이나 SSH 터널을 쓰세요.

## 구조

```
src/rfb/        프로토콜 코어: 접속·인증(auth), 픽셀 변환(pixel), 인코딩 해석(decode)
src/scale.rs    화면 축소·확대
src/keymap.rs   Windows 가상 키 → 키 코드 변환
src/config.rs   설정·연결 목록·주소 해석
src/transfer.rs 파일 전송용 scp 인자 조립과 오류 안내
src/win/        Windows 화면: 연결 창(connect), 세션 창(session), 키 처리(keyboard), 암호 보관(cred), 파일 전송 실행(files), 클립보드 연결(clipbridge)
src/bin/rfbprobe.rs   명령줄 점검 도구
tests/mock_server.rs  모의 서버 통합 테스트
```
