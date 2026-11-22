# Windows 실기기 확인용 별도 패키지

일반 앱 배포물과 구분된 합성 시험 전용입니다. 실제 Mac 계정은 사용하지 않습니다.

PowerShell에서 이 폴더로 이동하여 `powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\Run-QA.ps1`을 실행합니다. 프로세스 한 번에만 적용하는 실행 옵션이며 시스템 정책을 변경하지 않습니다. 스크립트는 아직 실제 Windows에서 실행하지 않았습니다.

두 창이 잠시 나타나며 성공/실패 인증과 화면 수신·크기 변경·보기 모드가 자동 시험됩니다. 실제 키 입력·클립보드 동기화·전역 키 후크는 시험 중 차단합니다. 127.0.0.1:15999가 이미 사용 중이면 종료합니다. 자신이 시작한 시험 프로세스만 닫습니다.

results-시간/good/result.json, bad/result.json, server.log와 합성 BMP 렌더 결과가 남습니다. 실제 Windows에서 통과해야 실기기 검증으로 기록할 수 있습니다. 이후 일반 배포물 ScreenSharingPort.exe로 실제 Mac에 접속하고 첫 화면/입력/DPI/설정/암호 저장을 따로 확인해야 합니다. 실제 암호를 채팅이나 로그에 보내지 마세요.
