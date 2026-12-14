# COM 포트 모니터

Windows에 연결된 COM 포트의 **번호, 장치 이름, 정상·오류 상태**를 실시간으로 보여주는 트레이 위젯입니다. Rust와 네이티브 Win32 API로 작성했으며, `ComportMonitorWidget.exe` 단일 파일로 실행합니다.

## 주요 기능

- **실시간 COM 포트 표시**: 연결된 COM 포트의 번호, 장치 이름, 정상·오류 상태를 위젯에 실시간으로 표시
- **트레이 아이콘·메뉴**: 트레이 아이콘과 메뉴로 위젯 표시/숨기기, 시작 시 자동 실행, 종료 등을 제어
- **위젯 조작**: 위젯을 드래그해 위치를 옮기고, 필요 없을 때 숨김
- **새 포트 알림**: 새 COM 포트가 연결되면 알림
- **자동 실행**: Windows 시작 시 자동으로 실행
- **자동 업데이트**: GitHub Releases의 새 버전을 안내하고, 사용자가 승인하면 다운로드·검증·설치·재시작까지 진행

## 요구 사항

- Windows 10 / 11 x64
- 설치 프로그램이나 별도 런타임 없이 `ComportMonitorWidget.exe` 단일 파일로 실행

## 다운로드 및 실행

[GitHub Releases](https://github.com/murse2000/ComportMonitorWidget/releases/latest)에서 최신 `ComportMonitorWidget.exe`를 내려받아 원하는 폴더에 두고 실행합니다.

## 빌드 및 테스트

Rust 안정판 툴체인(`x86_64-pc-windows-msvc`)이 필요합니다.

```powershell
# 테스트
cargo test

# 릴리스 빌드
cargo build --release
```

빌드 결과물은 `target\release\ComportMonitorWidget.exe`입니다.

- 릴리스 프로필(`Cargo.toml`)에 `opt-level = "z"`, LTO, `codegen-units = 1`, `strip = true`, `panic = "abort"`가 설정되어 있습니다.
- `.cargo\config.toml`의 `+crt-static` 설정으로 C 런타임을 정적으로 링크해 단일 exe로 배포합니다.
- `build.rs`가 애플리케이션 매니페스트, 버전 리소스, `assets\app.ico` 아이콘을 실행 파일에 임베드합니다.
- UI 미리보기용 개발 플래그: `--demo`, `--demo-many`, `--demo-update`, `--demo-dialog` (가짜 포트/업데이트 데이터로 위젯과 대화상자를 표시), `--self-test` (기본 파서 자체 점검).

### 로컬 패키징 스크립트

`cargo test`와 `cargo build --release`를 실행한 뒤, 릴리스 워크플로우와 같은 이름의 산출물을 `dist\` 폴더에 만듭니다.

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\package-release.ps1
```

| 파일 | 내용 |
| --- | --- |
| `dist\ComportMonitorWidget.exe` | 릴리스 실행 파일 |
| `dist\SHA256SUMS.txt` | `<소문자 SHA-256>  ComportMonitorWidget.exe` 형식의 체크섬 파일 |

`-SkipTests`, `-SkipBuild` 스위치로 해당 단계를 건너뛸 수 있습니다.

## 릴리스 방법

릴리스 태그는 `vX.Y.Z` 형식(예: `v1.0.0`)이며, `Cargo.toml`의 `[package] version`과 정확히 같아야 합니다.

1. `Cargo.toml`의 `version`을 올립니다. (예: `1.0.0` → `1.0.1`)
2. `cargo test`와 `cargo build --release`로 확인한 뒤 변경 사항을 커밋·푸시합니다. (`Cargo.lock` 변경도 함께 커밋)
3. 같은 커밋에 태그를 만들고 푸시합니다.

   ```powershell
   git tag v1.0.1
   git push origin v1.0.1
   ```

4. GitHub 저장소의 **Actions → Release Windows widget → Run workflow**에서 `tag`에 `v1.0.1`을 입력해 실행합니다.
5. 워크플로우가 끝나면 GitHub Releases에 새 버전이 공개됩니다.

### GitHub Actions 릴리스 워크플로우

`.github\workflows\release.yml`은 `workflow_dispatch`로 실행되며 다음을 검증하고 배포합니다.

- 입력된 태그가 `^v[0-9]+\.[0-9]+\.[0-9]+$` 형식인지 확인
- 태그가 `Cargo.toml`의 `[package] version`과 일치하는지 확인
- 체크아웃된 커밋이 태그가 가리키는 커밋과 같은지 확인
- `cargo test` 성공 후 `cargo build --release` 실행
- `ComportMonitorWidget.exe`와 `SHA256SUMS.txt`를 만들고 PE 버전과 파일 크기를 확인
- 릴리스가 없으면 초안으로 만들고 자산을 올린 뒤(`gh release create ... --verify-tag --draft --generate-notes`) `gh release edit --draft=false --latest`로 공개
- 릴리스가 이미 있으면 자산을 `--clobber`로 교체한 뒤 최신 릴리스로 공개

### 로컬에서 직접 배포하기

워크플로우 대신 로컬에서 패키징하고 `gh` CLI로 배포하려면:

```powershell
.\scripts\package-release.ps1
gh release create v1.0.1 dist\ComportMonitorWidget.exe dist\SHA256SUMS.txt --verify-tag --title "COM 포트 모니터 v1.0.1" --generate-notes --latest
```

이미 릴리스가 있으면 아래 명령으로 자산을 교체합니다.

```powershell
gh release upload v1.0.1 dist\ComportMonitorWidget.exe dist\SHA256SUMS.txt --clobber
```

`gh` CLI는 `gh auth login`으로 인증되어 있어야 하며, 태그는 원격 저장소에 푸시되어 있어야 합니다(`--verify-tag`).

## 자동 업데이트

앱은 GitHub Releases를 통해 스스로 업데이트합니다.

1. **확인**: GitHub Releases latest API로 최신 릴리스 정보를 조회해 새 버전이 있는지 확인합니다.
2. **안내**: 새 버전이 있으면 릴리스 이름과 변경 내역을 보여주고 설치할지 묻습니다. 사용자가 승인한 경우에만 진행합니다.
3. **다운로드**: 릴리스 자산 `ComportMonitorWidget.exe`를 `%LOCALAPPDATA%\ComportMonitorWidget\updates`에 내려받으며 진행률을 표시합니다.
4. **검증**: 릴리스 자산 메타데이터의 SHA-256 digest와 내려받은 파일의 해시를 비교하고, 실행 파일의 PE 버전이 대상 릴리스 버전과 맞는지 확인합니다. 검증을 통과하지 못하면 설치하지 않습니다.
5. **설치·재시작**: `--apply-update` 헬퍼가 실행 파일을 새 버전으로 교체합니다. 교체에 실패하면 기존 실행 파일로 롤백하고, 성공하면 새 버전으로 앱을 다시 시작합니다.

릴리스마다 함께 올라가는 `SHA256SUMS.txt`로 내려받은 파일을 직접 확인할 수도 있습니다.

```powershell
Get-FileHash .\ComportMonitorWidget.exe -Algorithm SHA256
Get-Content .\SHA256SUMS.txt
```

## 저장소 구조

```text
ComportMonitorWidget/
├─ .github/workflows/release.yml   # GitHub Releases 배포 워크플로우
├─ .cargo/config.toml              # x86_64-pc-windows-msvc 정적 CRT 설정
├─ scripts/package-release.ps1     # 로컬 릴리스 패키징 스크립트
├─ assets/app.ico                  # 앱/트레이/창 아이콘 (멀티 사이즈 ICO)
├─ src/
│  ├─ main.rs                      # 진입점, 단일 인스턴스, --apply-update/--self-test
│  ├─ widget.rs                    # 위젯 창, 트레이 아이콘·메뉴, 갱신·업데이트 흐름
│  ├─ paint.rs / layout.rs / theme.rs  # GDI+ 커스텀 페인팅, 논리 레이아웃, 색상 토큰
│  ├─ gfx.rs / window.rs / winutil.rs  # GDI+·Win32 래퍼
│  ├─ ports.rs / startup.rs / settings.rs  # COM 포트 열거, 자동 실행, 설정 저장
│  ├─ demo.rs                      # UI 미리보기용 데모 데이터
│  ├─ update_dialog.rs             # 업데이트 안내·승인·진행률 대화상자
│  └─ update/                      # GitHub Releases 확인·다운로드·검증·설치 헬퍼
├─ build.rs                        # 아이콘·매니페스트·버전 리소스 임베드
├─ app.manifest                    # PerMonitorV2 DPI, 공용 컨트롤 v6 매니페스트
├─ Cargo.toml / Cargo.lock         # 패키지·의존성 정의
├─ LICENSE
└─ .gitignore
```

## 라이선스

MIT (`Cargo.toml`의 `license = "MIT"`).
