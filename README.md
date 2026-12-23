# AInteractive

개발 화면에서 요소를 찍어 댓글을 등록하고 같은 핀에서 수정 결과를 확인하는 로컬 웹앱입니다. 서버·CLI·워커는 Rust 네이티브 실행 파일로, 관리 화면과 인스펙터는 Rust로 만든 WebAssembly 모듈로 실행합니다. 앱을 제공하는 데 Node.js는 필요 없습니다.

[관리 화면 예시](docs/evidence/rust-workspace.png) · [Rust 구현과 검증 결과](docs/implementation-plan.md) · [오케스트레이터 지침](integrations/codex/SKILL.md)

## 빌드와 실행

`/Users/kmh/projects/AInteractive`에서 실행하세요. 처음에는 rustup으로 도구 모음을 준비하고 `wasm-bindgen`을 저장소의 `tools/bin`에 설치합니다.

```sh
export CARGO_BUILD_JOBS=1 RAYON_NUM_THREADS=1 GOMAXPROCS=1
rustup toolchain install 1.100.1 --profile minimal
rustup target add --toolchain 1.100.1 wasm32-unknown-unknown
nice -n 12 cargo +1.100.1 install --locked --root tools --version 0.2.130 wasm-bindgen-cli -j1
```

```sh
nice -n 12 cargo +1.100.1 build -j1 -p ai-server -p ai -p ai-worker
nice -n 12 cargo +1.100.1 run -p xtask -- build-web
target/debug/ai-server
```

- `ai-server`, `ai`, `ai-worker`를 같은 디렉터리(`target/debug` 또는 `target/release`)에 둡니다. `build-web`은 두 Wasm 모듈과 로더를 `public/pkg`에 생성합니다.
- 서버는 빌드한 저장소의 절대 경로를 기준으로 웹 파일과 오케스트레이터 지침을 찾습니다.
- [관리 화면](http://localhost:4310)은 같은 출처의 `/api`를 사용합니다. 웹 포트는 `AINTERACTIVE_WEB_PORT`, 로컬 REST API(`127.0.0.1:4311`) 포트는 `AINTERACTIVE_PORT`로 바꿉니다. 데이터는 `AINTERACTIVE_HOME`(기본 `~/.ainteractive`)에 저장합니다.
- 서버 터미널을 열어 두세요. [프로젝트 등록·수정](docs/registration.md)에 필요한 일회용 승인 코드가 표시됩니다.

## macOS 데스크톱 앱

[Tauri 데스크톱 앱](desktop/src/main.rs)은 Rust와 macOS의 WKWebView를 사용합니다. `pnpm desktop:mac`으로 빌드하고 [AInteractive.app](target/debug/bundle/macos/AInteractive.app)을 엽니다. 로컬 테스트용 서명만 적용합니다. [AInteractive.command](AInteractive.command)를 더블클릭해도 같은 앱을 열 수 있습니다.

앱을 열면 [시작 코드](desktop/src/startup.rs)가 AInteractive 서버(4310·4311)를 확인합니다. 이 저장소와 같은 상위 폴더의 `nowz-new`가 `http://localhost:5173`으로 등록돼 있으면 NOWZ 개발 서버(5174)와 [프록시](docs/install.md#웹앱-탭에서-연결하기)(5173)도 준비합니다. 한 프로젝트만 등록돼 있으면 바로 엽니다. 로그인은 앱 전용 저장소를 사용합니다.

- 꺼진 서비스만 `~/.local/bin/hc`로 시작합니다. Herdr 창을 열 필요가 없습니다. 앱을 종료해도 세션을 유지하며 다음 실행 때 재사용합니다. 자동 실행한 서버의 승인 코드는 Herdr의 `rs-app` 세션에 표시됩니다.
- NOWZ는 `.nvmrc`의 Node 버전, Yarn과 Doppler 로그인이 필요합니다. 세션 이름은 `nowz-dev-5174`, `nowz-proxy-5173`입니다. 다른 프로그램이 포트를 사용 중이면 자동 종료하지 않습니다. 충돌을 해결한 뒤 **다시 시도**를 누르세요.
- 다른 프로젝트는 개발 서버를 별도로 실행하세요. 앱은 등록 정보에서 임의의 실행 명령을 읽지 않습니다.

## 웹앱에서 바로 연결하기

[기존 포트로 프록시 실행](docs/install.md#웹앱-탭에서-연결하기) 후 프로젝트를 열면 같은 탭에서 요소를 선택할 수 있습니다. 개발 서버를 다른 포트로 실행하고 기존 포트로 HTTP와 WebSocket을 전달합니다. 프로젝트 파일 수정은 필요 없습니다.

## 전용 Chrome 창에서 연결하기

1. 로컬 개발 서버와 AInteractive를 실행하고 [프로젝트를 등록](docs/registration.md)합니다.
2. 프로젝트를 열어 **Chrome에서 연결**을 누릅니다. 터미널에서는 `target/debug/ai-server preview`를 실행해도 됩니다. 이미 실행 중이던 구버전 서버에서는 실행 파일을 사용하세요.
3. 새 창에서 로그인한 뒤 **댓글**을 눌러 요소를 선택하세요. 새 창을 열 때마다 별도 프로필을 사용합니다. 같은 창에서 프로젝트를 바꾸면 등록돼 있던 다른 프로젝트에도 연결됩니다.

[프록시의 동작과 제한](docs/install.md) · 별도 창 없이 직접 연결하려면 아래 개발용 플러그인을 사용할 수 있습니다.

## 기존 Vite 프로젝트의 연결 변경

이전 플러그인이나 복사해 둔 모듈을 쓰고 있다면 개발 전용 설정의 가져오기 경로를 아래처럼 바꾸고 Vite를 재시작하세요. [플러그인](docs/install.md)은 저장소의 `public/pkg`를 읽으므로 `index.mjs`만 옮기면 작동하지 않습니다.

```js
import { ainteractive } from "/Users/kmh/projects/AInteractive/packages/vite-plugin/index.mjs";
```

## 댓글에서 결과 확인까지

1. 등록한 프로젝트를 [웹앱 프록시, 전용 Chrome 창 또는 개발용 플러그인](docs/install.md)으로 연결합니다.
2. **탐색**에서 원하는 화면을 열고 **댓글**로 전환합니다. 같은 경로에서 최대 20개 요소를 한 댓글로 묶을 수 있습니다.
   - 클릭하면 한 요소를, 드래그하면 범위 안의 요소를 바로 확정합니다.
   - Ctrl 또는 ⌘를 누른 채 클릭하면 요소를 추가하거나 빼고, 드래그하면 범위를 추가합니다. 이어서 더 선택할 수 있습니다.
   - 선택을 마치려면 선택 완료 버튼을 누르거나 개발 화면 안에서 Enter를 누르세요. 키를 놓고 마지막 요소를 클릭하면 그 요소까지 추가해 확정합니다. Esc로 취소합니다.
3. 등록하면 선택한 요소 전체에 댓글 ID와 번호가 하나씩 부여됩니다. 지정한 Codex 대화로 자동 전달을 시도하며 메시지 첫 줄에 댓글 본문이 인용됩니다. **댓글과 선택한 UI 원본이 외부 모델에 전달될 수 있으므로 공유 가능한 프로젝트만 연결하세요.**
4. 기존 대화의 오케스트레이터가 Herdr 읽기 전용 워커의 제안을 검토하고 모든 대상에서 결과를 확인합니다. 안전한 제안 하나로 전체를 수정할 수 없으면 적용 전에 범위를 묻거나 댓글을 나눠 달라고 요청합니다. 같은 대화에서 답하세요. 핀에서 변경 파일과 전후 결과를 확인한 뒤 사용자가 **해결**을 결정합니다. 커밋·푸시·배포는 자동화하지 않습니다.

실제 전달에는 로그인한 Codex CLI, 로컬 `hc`, 같은 사용자로 실행 중인 Herdr와 Codex 앱이 필요합니다. [워커](docs/daemon.md)는 Codex 데몬의 정식 `0.x.y` 버전 중 `0.179.0` 이상을 지원하며, 읽기 전용·네트워크 차단 등 격리 조건을 확인한 뒤에만 원본을 보냅니다.

서버는 시도마다 `codex queue --resume`으로 지정 대화에 한 번만 전달합니다. 명령이 정상 종료돼도 대화 자동 재개 실패 경고가 있으면 즉시 **전달 불명**으로 바뀝니다. **접수 대기** 중 90초 동안 시작 회신이 없거나 전달 결과를 확인할 수 없어도 **전달 불명**으로 바뀝니다. 자동으로 다시 보내지 않으며 취소 전까지 같은 시도의 늦은 회신을 받습니다. [기존 대화에서 미접수를 확인한 뒤에만 전달을 취소하세요.](integrations/codex/README.md#보관과-복구)

## React 예제와 브라우저 검사

Node.js 26과 pnpm 10.33.3은 React 예제와 브라우저 QA에 사용합니다. 처음에 `pnpm install`로 의존성을 준비하고 예제를 볼 때 별도 터미널에서 `pnpm fixtures`를 실행하세요.

| 예제 | 개발 출처 | 저장소 루트 |
| --- | --- | --- |
| 모래 서재 | `http://127.0.0.1:4312` | `/Users/kmh/projects/AInteractive/fixtures/project-a` |
| 초록 정원 | `http://127.0.0.1:4313` | `/Users/kmh/projects/AInteractive/fixtures/project-b` |

브라우저 검사에는 Playwright용 Chromium이 필요합니다. 인수 시험은 `pnpm fixtures`와 별도로 전용 포트(기본 4710~4713)에서 임시 DB와 예제 복사본을 사용합니다.

프록시 검사는 `node tests/rust-preview.mjs`로 실행합니다. 테스트 전용 포트 4810, 4811, 4812을 사용합니다.

## 기존 macOS 검증 기록

네이티브 빌드, `xtask build-web`, 코드 형식 검사와 [크레이트별 테스트](docs/implementation-plan.md)가 통과했습니다. Linux는 검증하지 않았습니다.

- [SQLite v1 호환성](docs/rust-db-compat.md) 검사에서 기존 형식의 프로젝트와 댓글을 읽고 서버 재시작 후 중복 전달이 없음을 확인했습니다.
- [브라우저 인수 시험](tests/rust-e2e.mjs)은 Codex와 Herdr 전달을 모의해 통과했습니다.
- [스타일 검사](tests/rust-style.mjs)에서 메시지 전달 모달의 검색 안내 문구 색상이 `rgb(217, 220, 225)`에서 `rgb(98, 105, 120)`으로 바뀌고 초대장 전달 모달의 스타일은 유지됐습니다.
- 워크스페이스 테스트 39건과 `pnpm run qa`가 통과했습니다. [H-721 실제 앱 연동 시험](docs/rust-desktop.md)에서도 [원래 핀의 확인 요청](docs/evidence/rust-desktop.png)을 확인했습니다.

## 이전 버전 기록

이전 TypeScript 버전의 [Phase 0 실험](docs/phase-0.md), [인수 시험](docs/acceptance.md), [H-721 실제 대화 시험](docs/desktop-live.md)은 과거 기록입니다. Rust 버전의 검증 결과로 사용하지 않습니다.
