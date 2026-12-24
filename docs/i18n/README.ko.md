<div align="center">

# AInteractive

## 당신은 방향을 정하고, AI는 완성합니다.

**AI 에이전트 관리에서 벗어나, 결과에 집중하세요.**

원하는 결과를 알려주세요. AI 팀이 작업 계획부터 구현, 코드 리뷰, 검증까지 맡습니다.

[English](../../README.md) · **한국어** · [日本語](README.ja.md) · [简体中文](README.zh-CN.md) · [Español](README.es.md)

</div>

로컬에서 개발 중인 웹 화면에 수정할 요소를 선택해 작업을 요청하고, 같은 위치에서 변경 결과를 확인하는 macOS 개발 도구입니다.

### 계획 → 위임 → 검토

| 단계 | 사용자가 하는 일 | AInteractive가 하는 일 |
| --- | --- | --- |
| 계획 | 화면에서 바꿀 부분을 고르고 원하는 동작을 적습니다. | 선택한 요소와 화면 정보를 수집합니다. |
| 위임 | 수정할 요소와 작업 내용을 지정합니다. | 워커별로 수정할 파일을 나누고, 변경 사항을 검토해 필요하면 재작업을 요청합니다. |
| 검토 | 요청한 위치에서 직접 동작을 확인합니다. | 하단에 변경 파일과 검사 결과를 보여줍니다. |

[빌드와 실행](#빌드와-실행) · [내 프로젝트 연결하기](#내-프로젝트-연결하기) · [예제로 시작하기](guide.ko.md#예제로-시작하기) · [전체 작업 흐름도 보기](guide.ko.md#작동-방식)

## 빌드와 실행

| 용도 | 준비할 도구 |
| --- | --- |
| macOS에서 빌드 | Git, [Xcode Command Line Tools](https://v2.tauri.app/start/prerequisites/), [rustup](https://rustup.rs/), [Node.js 26](https://nodejs.org/en/download), [pnpm 10.33.3](https://pnpm.io/installation) |
| 작업 접수와 실행 | 로그인한 [Antigravity CLI](https://antigravity.google/docs/cli/headless/) 또는 [Codex 앱](https://developers.openai.com/codex/app/)과 [Codex CLI](https://developers.openai.com/codex/cli/), [Herdr Core](https://herdr.dev/core/)의 `hc` |
| Gemini 리드 또는 워커 | 로그인한 [Antigravity CLI](https://antigravity.google/docs/cli/)의 `agy` |
| 전용 브라우저 창에서 연결 | Google Chrome 또는 Chromium 계열 브라우저 |

Codex 앱과 Herdr는 같은 macOS 사용자로 실행하세요. Codex 리드·워커는 실행 중인 로컬 Codex 데몬의 정식 `0.179.0` 이상 `1.0.0` 미만 버전을 지원합니다. 데스크톱 앱은 서버를 시작할 때 `~/.local/bin/hc`를 사용합니다.

```sh
git clone https://github.com/MinhoKang/AInteractive.git
cd AInteractive
pnpm install --frozen-lockfile
rustup toolchain install 1.100.1 --profile minimal
rustup target add --toolchain 1.100.1 wasm32-unknown-unknown
cargo +1.100.1 install --locked --root tools --version 0.2.130 wasm-bindgen-cli -j1
pnpm run build
```

### macOS 데스크톱 앱

```sh
pnpm desktop:mac
open target/debug/bundle/macos/AInteractive.app
```

빌드한 저장소는 원래 위치에 두세요. 다음부터는 [AInteractive.command](../../AInteractive.command)를 더블클릭하세요.

### 브라우저

브라우저로 사용하려면 `target/debug/ai-server`를 실행하고 [관리 화면](http://localhost:4310)을 여세요. 앱이 이미 서버를 시작했다면 주소만 열면 됩니다.

## 내 프로젝트 연결하기

> **작업을 추가하면 실제 파일이 바뀔 수 있습니다.** 작업과 답변, 선택한 요소 정보, 관련 UI 코드와 변경 내용이 선택한 외부 모델에 전달될 수 있습니다. 공유 가능한 프로젝트만 연결하세요. 워커는 수정 대상 파일의 원본과 Git 상태를 검사하고, 커밋·푸시·배포는 사용자가 결정합니다.

1. 대상 프로젝트에서 평소 사용하는 명령으로 개발 서버를 실행합니다. 프로젝트 루트에서 `pwd -P`로 절대 경로를 확인합니다.
2. 요청을 접수할 기존 대화를 엽니다. Gemini는 `agy conversations list`에서 대화 ID를 확인합니다. Codex는 macOS에서 **⌘ + ⌥ + L**로 대화 링크를 복사한 뒤 `codex://threads/` 뒤의 UUID만 가져옵니다. [대화 링크와 단축키](https://learn.chatgpt.com/docs/app/commands)
3. 홈에서 **프로젝트 등록**을 누르고 프로젝트 이름, 개발 서버 주소(예시 `http://localhost:5173`), `src/`가 있는 폴더의 절대 경로를 입력합니다. Codex 또는 Gemini를 선택하고 대화 제목과 UUID를 입력합니다.
4. **등록 후 열기**를 누릅니다. 승인 코드를 요청하면 Herdr의 `rs-app` 세션이나 서버 터미널에 표시된 코드를 5분 안에 입력하고 다시 등록합니다.
5. 프로젝트를 열고 **연결됨**이 보이지 않으면 **Chrome에서 연결**을 누르거나 [프록시 또는 Vite 플러그인](guide.ko.md#화면에서-요소-선택하기)을 설정합니다.

## 작업 추가부터 결과 확인까지

미리보기에서 작업할 화면을 연 다음 **작업 추가**를 선택합니다. 같은 화면 경로에서 최대 20개 요소를 한 작업으로 묶을 수 있습니다.

버튼을 선택하고 “받는 사람을 선택하기 전까지 보내기 버튼을 비활성화해 주세요”라고 적은 뒤 **추가**를 누릅니다.

**답변 필요**가 표시되면 연결한 대화에서 답합니다. **검토 필요**가 표시되면 핀을 열고 하단의 **작업 기록**과 **검증 결과**를 확인하고 화면을 직접 점검한 뒤 **작업 완료**를 누릅니다.

[프로젝트 등록](guide.ko.md#프로젝트-등록) · [실행 설정](guide.ko.md#실행-설정) · [문제 해결](guide.ko.md#문제-해결) · [개발 및 검증](guide.ko.md#개발-및-검증)
