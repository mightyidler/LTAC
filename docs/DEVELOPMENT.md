# 개발과 검증

Windows x64에서 `rust-toolchain.toml`에 지정한 Rust, Visual Studio C++ 빌드 도구,
Windows SDK의 `fxc.exe`가 필요합니다. SDK 자동 검색이 실패하면 `GPUI_FXC_PATH`에
컴파일러의 전체 경로를 지정합니다. 앱 실행에는 Node.js와 WebView2가 필요하지 않습니다.

```powershell
cargo run --locked --manifest-path src-tauri/Cargo.toml --bin LTAC
cargo build --locked --release --manifest-path src-tauri/Cargo.toml --bin LTAC
```

`src-tauri/` 경로는 기존 Cargo 명령과의 호환성을 위해 유지합니다.
`src/view.rs`에서 GPUI 화면을 구성하고 `src/native.rs`에서 Windows 트레이,
단일 실행, 창 수명과 Tokio 런타임을 관리합니다. 네트워크와 서비스 작업은 Tokio에서
실행합니다. 화면이 열려 있으면 상태 변경을 GPUI에 알려 최신 상태만 다시 읽습니다.
로그인 시 `--background`로 실행하면 처음 열기 전까지 Win32 메시지 큐에서 대기합니다.
창을 닫으면 동기화를 계속하면서 GPUI의 GPU 세션과 화면 갱신 스레드를 해제합니다.
트레이에서 창을 다시 열면 그래픽을 다시 초기화합니다. 트레이의 종료 메뉴는 앱 전체를 종료합니다.

## 테스트

```powershell
cargo test --locked --all-targets
cargo test --locked --manifest-path src-tauri/Cargo.toml --all-targets
cargo clippy --locked --all-targets -- -D warnings
cargo clippy --locked --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
```

Windows 바탕 화면에서 아래 명령으로 TV나 자동 시작 설정을 건드리지 않고 화면을 확인합니다.

```powershell
cargo test --locked --manifest-path src-tauri/Cargo.toml --bin LTAC render_native_pages -- --ignored --nocapture
cargo run --locked --manifest-path src-tauri/Cargo.toml --example check_native_frame
```

첫 명령은 모의 데이터로 화면을 열고, 마우스 휠과 픽셀 단위 스크롤 및 창 재열기를
확인합니다. 창을 닫기 전과 GPU 세션 해제 후의 작업 집합 및 전용 커밋도 출력합니다.
전체 앱 시작이나 첫 프레임 표시까지의 시간은 따로 측정해야 합니다. 성능 비교에는 같은 PC에서
동일한 등록 기기와 서비스 설정을 사용하고 릴리스 빌드 기준으로 로그인 직후, 창 표시 중,
창을 닫은 뒤의 CPU 시간과 전용 메모리를 기록합니다. 이전 버전은 WebView2 자식 프로세스도
포함합니다. 실제 TV와 PC 전원 동작은 하드웨어 환경에서 별도로 확인합니다.

## 설치와 업데이트

Node.js 24 이상과 NSIS 컴파일러를 설치한 뒤 `npm run desktop:release`를 실행합니다.
`makensis.exe`가 표준 설치 위치나 PATH에 없으면 `LTAC_MAKENSIS`에 전체 경로를 지정합니다.
스크립트는 서비스와 CLI, GPUI 앱을 빌드하고 `installer/LTAC.nsi`를 직접 컴파일합니다.
설치 파일은 `local/release/`에 생성합니다. 로컬에서 서명 없이 패키징을 확인하려면
릴리스 바이너리를 빌드한 뒤 `node tools/build-installer.mjs --unsigned`를 사용합니다.
기존 웹 화면은 `npm run preview:web`과 `npm run verify:web`에서만 따로 사용합니다.

`installer/LTAC.nsi`와 `tools/Manage-Service.ps1`이 서비스 설치·제거를
처리합니다. 사용자·서비스 설정과 인증 정보는 저장소 밖의 앱 데이터 폴더에 둡니다.

업데이트 공개 키는 `installer/release.json`에 유지합니다. 비밀 키는 저장소
밖에서 관리합니다. Rust 서명 도구는 `LTAC_SIGNING_PRIVATE_KEY`와
`LTAC_SIGNING_PRIVATE_KEY_PASSWORD`를 읽습니다. CI에서는 기존 GitHub Actions 시크릿을
이 환경 변수에 연결합니다.
`tools/check-release.mjs --package`와 `tools/verify-update.mjs <설치파일>`로
패키지 리소스와 서명을 검증할 수 있습니다.

## 버전 배포

변경 사항을 먼저 커밋한 뒤 아래 명령 하나로 배포합니다.

```powershell
npm run setup:hooks
npm run release -- 0.1.7
```

버전 번호는 예시입니다. 현재보다 높은 새 번호를 지정하세요. 명령은 원격 main을
가져와 로컬 미푸시 커밋을 rebase로 통합하고 npm·Cargo·설치 파일 버전 7곳을 맞춘 다음 GPUI·Rust
검증을 수행합니다. 통과하면 버전 커밋과 태그를 만들고 main과 태그를 원자적으로
함께 푸시합니다. 통합 충돌이 생기면 버전 변경·태그 생성 전에 중단합니다.
검증 실패 시 버전 파일을 원래대로 복구하고 커밋·태그·푸시는 만들지 않습니다.
푸시만 실패했다면 원인을 해결한 뒤 `git push --atomic origin main v0.1.7`로 재시도합니다.
이미 공개한 버전 태그는 이동하거나 재사용하지 않습니다.

일반 main 푸시는 Actions를 실행하지 않고, 버전 태그는 `Release LTAC` 하나를
실행합니다. PR과 필요 시 수동 실행으로 별도 검사할 수 있습니다. 릴리스에서도 데스크톱 테스트를 포함한 전체
검사를 수행하고, 설치 파일·서명·실제 설치 검증이 끝나야 공개합니다.
로컬 pre-push 훅은 main과 버전 태그를 올리기 전에 UI 검증을 수행합니다.
새 clone에서는 `npm run setup:hooks`를 한 번 실행해야 합니다.

설치와 업데이트 시 Windows 예약 작업 `LTAC Startup`을 등록합니다. 로그인하면 별도 지연 없이
설치된 `LTAC.exe --background`를 사용자 세션에서 일반 권한으로 실행합니다. 설치 프로그램은
기존 `Run` 자동 시작 항목을 정리하고, 제거 시 예약 작업을 삭제합니다.

설치 프로그램은 부팅 1분 후와 6시간마다 실행되는 Windows 예약 작업 `LTAC Update`를 등록합니다.
작업은 GitHub 최신 릴리스에 첨부한 `update.json`을 읽고, 새 버전의 설치 파일 서명을
검증한 뒤 사용자 입력 없이 설치합니다. 업데이트 전에 실행 중이던 LTAC는 설치 후
기존 사용자 세션의 트레이에서 다시 시작합니다. 앱의 업데이트 확인 버튼도 같은 작업을 실행합니다.
이 작업이 포함되기 전에 설치한 버전은 새 설치 프로그램으로 한 번 업데이트해야 합니다.
릴리스 생성 파일은 `local/release/`에만 쓰며 매번 main을 갱신하지 않습니다.
기존 앱은 raw main/update.json을 사용하므로 전환 후 첫 릴리스에서만 호환용
manifest를 main에 한 번 기록합니다. 다음 배포 명령이 이 커밋도 자동으로 동기화합니다.
이 manifest의 `release_asset_migration` 표시를 유지해야 합니다. 기존 앱은 이
전환 버전을 설치한 다음부터 최신 릴리스 첨부 파일을 사용합니다.

## 저장소 위생

`npm run setup:hooks`로 커밋 훅을 활성화합니다. 훅은 Git 인덱스의 실제 staged
내용을 검사하며, CI는 일반 push와 pull request에서도 파일명·비밀정보 패턴을
검사합니다. `node tools/check-repository.mjs --history`는 로컬 Git 이력을 검사합니다.
패턴 검사만으로 모든 정보 유출을 탐지할 수 없으므로 공개 자료도 직접 검토합니다.

실기 기록, 설정 백업, 캡처와 임시 산출물은 Git에서 제외되는 `local/`에 둡니다.
앱 소스는 `src/`, 데스크톱·설치 설정은 `src-tauri/`, GPUI 화면은 `src-tauri/src/view.rs`,
아이콘·폰트는 `resources/`, 회귀 테스트는 `tests/`와 `tools/check-*`에 둡니다.
폰트의 OFL 라이선스는 리소스와 함께 유지합니다.
