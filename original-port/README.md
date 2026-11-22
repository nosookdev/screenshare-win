# Screen Sharing Port — 원본 복원 로직 통합 앱

이 폴더는 선택한 Apple 메서드의 정책과 ARD 계산을 수작업 복원한 C++를 Rust/Win32에 통합한 별도 앱입니다. 저장소 루트의 기존 독립 클라이언트는 그대로 보존했습니다.

- [Windows 일반 앱 ZIP](ScreenSharingPort-Win64.zip) / [EXE](dist/ScreenSharingPort.exe)
- [사용법·지원 범위·검증 한계](app/README.md)
- [통합 앱 소스](app/) / [복원 C++ 및 원본 주소 대응](app/recovered/)
- [Windows 실기기 합성 검증 ZIP](ScreenSharingPort-Windows-QA.zip)
- [최신 검증 상태](integration-verification/final-status.json)
- [단일 HTML 기획서](../docs/Screen-Sharing-상세기획서.html)

CrossOver에서 Windows PE의 복원 C++/CNG 인증·화면 수신·Win32 UI, 단위25개 및 독립 서버 통합8개를 확인했습니다. 실제 Windows/NucBox 및 실제 Mac 계정 로그인은 미검증입니다. 원본 전체 소스 재빌드나 Apple 고성능 기능의 이식을 의미하지 않습니다.

Apple 원본 앱·프레임워크 메모리 스냅샷·전체 디컴파일 출력·빌드 캐시는 이 저장소에 추가하지 않았습니다. 기존 README.ko.md와 provenance의 외부 분석 경로는 Mac 작업 폴더의 분석 자료를 가리킵니다.
