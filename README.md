# Scout

순수 **Rust 네이티브(`eframe`/`egui`)**로 제작된 초고속 디스크 용량 분석기 & Spotlight 스타일 파일 검색기입니다.  
웹뷰(Electron/WebView2)나 외부 런타임 없이 단일 실행 파일로 동작합니다.

## 주요 기능

- **초고속 디스크 스캔**
  - **Windows NTFS MFT 직접 파싱** (관리자 권한 실행 시 `C:\` 160만 파일 약 3초 스캔, 일반 권한에서는 멀티스레드 표준 FS 스캔 자동 전환)
  - 하위 폴더만 갱신하는 **부분 재스캔** 지원
  - 컴팩트 아레나(`Node` 40바이트 이하) + CSR 인덱스로 저메모리 유지
- **시각화 & 분석**
  - **2단 중첩 트리맵(Nested Cushion Treemap)** + 트리 ↔ 트리맵 양방향 크로스 호버
  - **대용량 Top 100**, **확장자별 도넛 차트**, **파일 연령별 용량 분포**, **CSV 내보내기**
  - **스냅샷 저장 & 용량 변화 Diff** (이전 스냅샷과 폴더별 증감 비교)
- **파워 검색 (Spotlight / Raycast UX)**
  - `Ctrl+F` 즉시 검색, 비동기 디바운스(60 ms), 일치 키워드 하이라이트
  - 파워 쿼리 문법: `*.mp4`, `ext:rs`, `>100mb`, `<500kb`, `!node_modules`
  - 키보드 탐색: `↑`/`↓` 이동, `Enter` 트리 위치 보기, `Ctrl+Enter` 열기, `Del` / `Ctrl+Del` 휴지통 이동, `Shift+Del` / `Ctrl+Shift+Del` 영구 삭제
- **중복 파일 & 정리 도구**
  - 3단계 중복 파일 검사(크기 → 8 KB 지문 + NTFS 하드링크 제외 → 전체 SHA-256) + 대용량 우선 실시간 스트리밍 + 가상 스크롤(60fps)
  - 스마트 보존 규칙(가장 짧은 경로 / 최신 / 가장 오래된 파일 유지)
  - 빌드 캐시(`target`, `node_modules`, `.venv`, `.next`, GPU/Shader 캐시), 대용량 `.iso`/`.vhdx`, 다운로드 설치파일 자동 탐지
  - **휴지통 이동 / 영구 삭제 / OS 휴지통 용량 확인 및 휴지통 비우기** (`Enter` 확인 / `Esc` 취소)

## 다운로드 (Windows / macOS)

[GitHub Releases](https://github.com/ahyeon1117/scout/releases) 페이지에서 OS에 맞는 파일을 내려받으세요.

| 플랫폼 | 설치 파일 | 포터블 (무설치) |
| --- | --- | --- |
| **Windows (x64)** | `Scout-Setup-v*-windows-x64.exe` | `scout-v*-windows-x64.zip` |
| **macOS (Apple Silicon)** | `Scout-v*-macos-arm64.dmg` | `scout-v*-macos-arm64.tar.gz` |
| **macOS (Intel)** | `Scout-v*-macos-x64.dmg` | `scout-v*-macos-x64.tar.gz` |

> **참고**: Rust가 설치되어 있지 않은 PC에서도 바로 실행됩니다.

## 단축키

| 단축키 | 동작 |
| --- | --- |
| `Ctrl+F` | 검색창 포커스 |
| `↑` / `↓` / `←` / `→` | 트리 및 검색 결과 이동 · 펼침/접기 |
| `Enter` | 폴더 펼침/파일 열기 · 검색 결과 트리 이동 · 모달 확인 |
| `Delete` | 휴지통으로 이동 확인 모달 |
| `Shift+Delete` | 영구 삭제 확인 모달 |
| `Ctrl+Delete` / `Ctrl+Shift+Delete` | 검색창 포커스 상태에서 선택된 검색 결과 즉시 삭제 모달 |
| `F5` | 전체 재스캔 |
| `Esc` | 모달 닫기 / 검색 초기화 |

## 소스에서 빌드

```bash
cargo test
cargo build --release
```

Windows 포터블 배포 ZIP 생성:

```powershell
powershell -ExecutionPolicy Bypass -File package-release.ps1
```
