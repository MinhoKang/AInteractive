# AInteractive

로컬에서 개발 중인 웹 화면에 댓글을 달아 코드 수정을 요청하고, 같은 위치에서 변경 결과를 확인하는 macOS 개발 도구입니다.

예를 들어 **메시지 전달** 창의 **보내기** 버튼을 선택하고 “받는 사람을 한 명도 선택하지 않았을 때는 이 버튼을 비활성화해 주세요”라고 적습니다. 연결된 Codex 대화가 요청을 접수하면 리드가 수정할 파일을 정하고 워커가 코드를 변경합니다. 변경 파일과 검사 결과는 댓글 옆에 표시됩니다.

[설치와 실행](#빌드와-실행) · [예제로 시작하기](#예제로-시작하기) · [내 프로젝트 연결하기](#내-프로젝트-연결하기) · [실행 설정](#실행-설정) · [문제 해결](#문제-해결)

![초록 정원 예제에서 보내기 버튼에 붙인 댓글과 리드·워커 실행 현황, 워커의 검사 결과를 확인하는 화면](docs/evidence/rust-workspace.png)

## 사용하기 전에

각자 자신의 Mac에서 소스를 빌드하고 AI 계정과 로컬 저장소를 연결합니다. 데스크톱 앱과 브라우저는 같은 Mac의 로컬 서버를 사용합니다. 프로젝트 등록 정보, 댓글, 작업 기록은 기본적으로 `~/.ainteractive`에 저장됩니다. 팀원이 각자의 Mac에서 실행하면 댓글과 작업 큐도 각자 관리합니다.

**댓글을 등록하면 실제 파일이 바뀔 수 있습니다.** 댓글과 답변, 선택한 요소 정보, 관련 UI 코드와 변경 내용이 선택한 외부 모델에 전달될 수 있습니다. 공유 가능한 프로젝트만 연결하세요. 워커는 수정 대상 파일의 원본과 Git 상태를 검사하고, 커밋·푸시·배포는 사용자가 결정합니다.

| 용도 | 준비할 도구 |
| --- | --- |
| macOS에서 빌드 | Git, [Xcode Command Line Tools](https://v2.tauri.app/start/prerequisites/), [rustup](https://rustup.rs/), [Node.js 26](https://nodejs.org/en/download), [pnpm 10.33.3](https://pnpm.io/installation) |
| 댓글 접수와 작업 실행 | 로그인한 [Codex 앱](https://developers.openai.com/codex/app/)과 [Codex CLI](https://developers.openai.com/codex/cli/), [Herdr Core](https://herdr.dev/core/)의 `hc` |
| Gemini 리드 또는 워커 | 로그인한 [Antigravity CLI](https://antigravity.google/docs/cli/)의 `agy` |
| 전용 브라우저 창에서 연결 | Google Chrome 또는 Chromium 계열 브라우저 |

Codex 앱과 Herdr는 같은 macOS 사용자로 실행하세요. Codex 리드·워커는 실행 중인 로컬 Codex 데몬의 정식 `0.179.0` 이상 `1.0.0` 미만 버전을 지원합니다. 데스크톱 앱은 서버를 시작할 때 `~/.local/bin/hc`를 사용합니다.

## 빌드와 실행

### 1. 소스와 빌드 도구 준비

처음 설치할 때 터미널에서 실행하세요. 이후 명령은 별도 안내가 없으면 `AInteractive` 저장소 루트에서 실행합니다.

```sh
git clone https://github.com/MinhoKang/AInteractive.git
cd AInteractive
pnpm install --frozen-lockfile
rustup toolchain install 1.100.1 --profile minimal
rustup target add --toolchain 1.100.1 wasm32-unknown-unknown
cargo +1.100.1 install --locked --root tools --version 0.2.130 wasm-bindgen-cli -j1
```

### 2. 서버와 화면 빌드

```sh
pnpm run build
```

이 명령은 `target/debug/`에 `ai-server`, `ai`, `ai-worker`, `ai-catalog`를 만들고, `public/pkg/`에 관리 화면과 요소 선택 도구의 WebAssembly 파일을 생성합니다. 빌드가 끝나면 아래 두 실행 방법 중 하나를 선택하세요.

### macOS 데스크톱 앱

```sh
pnpm desktop:mac
open target/debug/bundle/macos/AInteractive.app
```

다음부터는 저장소의 [AInteractive.command](AInteractive.command)를 더블클릭해도 됩니다. 앱은 서버가 꺼져 있으면 Herdr의 `rs-app` 세션에서 시작합니다. 창을 닫아도 서버는 실행되며 다음에 앱을 열면 같은 서버에 연결합니다.

현재 앱은 로컬 개발용으로 서명됩니다. **빌드한 저장소를 원래 위치에 보관하세요.** 앱은 그 경로에서 서버 실행 파일과 웹 리소스, 작업 지침을 찾습니다. 다른 Mac에서 사용하려면 그 Mac에서 다시 빌드하세요.

프로젝트가 하나만 등록돼 있으면 앱이 해당 프로젝트를 바로 엽니다. 프로젝트를 추가하려면 왼쪽 위 AInteractive 로고를 눌러 홈으로 이동하세요.

### 브라우저

```sh
target/debug/ai-server
```

터미널을 열어 둔 채 [관리 화면](http://localhost:4310)을 엽니다. 앱이 이미 서버를 시작했다면 같은 주소로 바로 접속하세요. 빌드된 서버와 관리 화면은 Node.js 없이도 실행됩니다.

## 예제로 시작하기

저장소에 포함된 두 React 예제에는 요소 선택용 Vite 플러그인이 설정돼 있습니다. 새 터미널에서 저장소 루트로 이동해 실행하세요.

```sh
(cd fixtures/project-a && pwd -P)
pnpm fixtures
```

첫 번째 명령이 출력한 경로를 **모래 서재**의 **로컬 저장소 경로**에 그대로 붙여넣으세요. 두 번째 명령은 두 예제의 개발 서버를 실행합니다.

| 프로젝트 | 개발 서버 주소 | 예제 폴더 |
| --- | --- | --- |
| 모래 서재 | `http://127.0.0.1:4312` | [fixtures/project-a](fixtures/project-a) |
| 초록 정원 | `http://127.0.0.1:4313` | [fixtures/project-b](fixtures/project-b) |

1. Codex 앱에서 예제 작업을 받을 로컬 대화를 열고 아래 [프로젝트 등록 절차](#프로젝트-등록)에 따라 **모래 서재**를 등록합니다.
2. AInteractive에서 모래 서재를 열고 **연결됨**을 확인합니다. **탐색** 모드에서 **데모 로그인 → 메시지 전달**을 누릅니다.
3. **댓글**로 전환하고 **보내기** 버튼을 선택합니다. “채팅방을 선택하기 전에는 보내기 버튼을 비활성화하고, 한 곳 이상 선택하면 활성화해 주세요”라고 적고 **댓글 등록**을 누릅니다.
4. 작업이 끝나면 선택한 채팅방이 0개일 때와 1개일 때 버튼 상태를 비교합니다. 댓글의 변경 파일과 검사 결과를 검토한 뒤 **해결**을 누릅니다.

이 예제도 실제 AI 사용량을 소모하고 `fixtures/project-a/src/`의 파일을 수정합니다. 모델 호출 없이 흐름만 확인하려면 [자동화 검사](#자동화-검사)를 사용하세요.

## 내 프로젝트 연결하기

### 프로젝트 등록

1. 대상 프로젝트에서 평소 사용하는 명령으로 개발 서버를 실행합니다. 프로젝트 루트에서 `pwd -P`로 절대 경로를 확인합니다.
2. Codex 앱에서 요청을 접수할 로컬 대화를 엽니다. macOS에서 **⌘ + ⌥ + L**로 대화 링크를 복사한 뒤 `codex://threads/` 뒤의 UUID만 가져옵니다. [대화 링크와 단축키](https://learn.chatgpt.com/docs/app/commands)
3. AInteractive 홈의 **프로젝트 등록**에 아래 항목을 입력합니다. 처음에는 실행 설정을 기본값으로 두어도 됩니다.
4. **프로젝트 등록**을 누르고 승인 코드 입력란이 나타나면 서버가 표시한 일회용 코드를 입력해 다시 등록합니다. 코드는 5분간 유효합니다.

| 입력 항목 | 입력할 값 |
| --- | --- |
| 프로젝트 이름 | 앱에서 구분할 이름 |
| 개발 서버 주소 | `http://localhost:5173`처럼 경로를 뺀 주소. `localhost`와 `127.0.0.1` 중 실제 개발 서버에 맞는 표기를 사용하세요. |
| 로컬 저장소 경로 | 대상 프로젝트의 `src/`가 있는 폴더의 절대 경로 |
| Codex 대화 제목 | 연결할 대화의 제목 |
| Codex 대화 ID | 해당 대화에서 복사한 36자 UUID |

**승인 코드 위치**는 서버를 시작한 방법에 따라 달라집니다. 데스크톱 앱이 자동으로 시작했다면 Herdr에서 `rs-app` 세션을 열고, 직접 실행했다면 `ai-server`를 실행한 터미널을 확인하세요.

### 화면에서 요소 선택하기

등록한 프로젝트를 열고 미리보기 위에 **연결됨**이 표시되는지 확인하세요. 화면은 보이지만 요소를 선택할 수 없다면 다음 중 한 가지 방법으로 연결합니다.

| 사용 환경 | 연결 방법 |
| --- | --- |
| 개발 서버를 그대로 사용 | **Chrome에서 연결**을 누릅니다. 새 창은 별도 프로필을 사용하므로 필요한 경우 다시 로그인합니다. |
| 데스크톱 앱 안에서 작업 | 개발 서버를 다른 포트로 옮기고 등록한 주소에서 AInteractive 프록시를 실행합니다. |
| Vite 설정을 직접 관리 | [예제 설정](fixtures/project-a/vite.config.mjs)을 참고해 [개발용 플러그인](packages/vite-plugin/index.mjs)을 추가하고 Vite를 재시작합니다. 가져오기 경로는 설치한 저장소 위치에 맞춥니다. |

예를 들어 등록 주소가 `http://localhost:5173`이라면 대상 개발 서버를 `127.0.0.1:5174`에서 실행하고, AInteractive 루트의 별도 터미널에서 아래 명령을 실행합니다.

```sh
target/debug/ai-server proxy http://localhost:5173 5174
```

프록시는 미리보기의 HTML에 요소 선택 도구를 추가합니다. 프로젝트에 맞는 포트 설정과 브라우저 제한은 [연결 가이드](docs/install.md)를 참고하세요.

<details>
<summary>NOWZ 개발 환경의 자동 실행 조건</summary>

AInteractive와 같은 상위 폴더에 있는 `nowz-new`를 `http://localhost:5173`으로 등록하면 데스크톱 앱이 개발 서버(5174)와 프록시(5173)를 자동으로 준비합니다. `.nvmrc`에 지정된 Node.js, Yarn, Doppler 로그인이 필요합니다. 실행 기록은 Herdr의 `nowz-dev-5174`, `nowz-proxy-5173` 세션에서 확인합니다. 다른 프로젝트의 개발 서버는 직접 실행하세요.

</details>

## 댓글에서 결과 확인까지

**탐색**으로 작업할 화면을 연 다음 **댓글**로 전환합니다. 같은 화면 경로에서 최대 20개 요소를 한 댓글로 묶을 수 있습니다.

| 동작 | 조작 |
| --- | --- |
| 요소 하나 또는 영역 선택 | 클릭 또는 드래그 |
| 여러 요소 추가·해제 | ⌘ 또는 Ctrl을 누른 채 클릭. 드래그하면 영역을 추가합니다. |
| 선택 확정 | **선택 완료** 또는 미리보기 안에서 Enter |
| 선택 취소 | Esc |

**댓글 등록**을 누르면 선택한 요소에 핀이 생깁니다. 새 댓글은 다음 순서로 처리됩니다.

1. **오케스트레이터**가 연결된 Codex 대화에서 요청을 접수하고 리드에게 위임합니다. 추가 질문과 최종 결과도 이 대화로 돌아옵니다.
2. **리드**가 관련 코드와 자원 상태를 확인하고 수정할 파일이 겹치지 않도록 작업을 나눕니다.
3. **워커**가 배정된 파일의 원본을 확인하고 변경 사항을 기록합니다. 리드는 실제 변경 내용과 검사 결과를 검토해 필요하면 재작업을 요청합니다.
4. **답변 필요**가 표시되면 연결한 대화에서 답합니다. **확인 요청**이 표시되면 핀에서 변경 파일과 검사 근거를 확인하고 실제 화면을 점검한 뒤 **해결**을 누릅니다.

워커는 등록한 루트의 `src/`에서 선택한 요소와 연결할 수 있는 UI 파일을 찾습니다. 한 번에 최대 16개 파일, 총 64,000바이트까지 읽습니다. 첫 수정 전에 대상 파일에 미커밋 변경이 있거나 작업 도중 원본이 달라지면 쓰기를 중단합니다. [지원 파일과 검토·복구 절차](docs/daemon.md)

### 작동 방식

아래는 여러 워커가 병렬로 작업하는 예시입니다. 실제 워커 수는 작업 범위와 동시 실행 한도에 따라 달라집니다.

```mermaid
flowchart TD
    A["👤 사용자"] --> B["AInteractive<br/>실제 개발 화면"]
    B --> C["수정할 요소 선택 및 댓글 작성"]
    C --> D["화면 정보 + 컴포넌트 정보<br/>+ 사용자 요구사항"]

    D --> E["🧠 오케스트레이터<br/>Codex"]
    E --> F["작업 접수 및 서버 위임"]
    F --> G["AInteractive 작업 스케줄러"]

    G --> H["프로젝트별 모델 설정 확인"]
    H --> I["AI 사용량 및 시스템 리소스 확인"]
    I --> J{"작업 실행 가능?"}

    J -->|리소스 부족 또는 실행 한도 초과| K["작업 대기열"]
    K --> I

    J -->|실행 가능| L["Herdr<br/>독립 리드 세션 실행"]

    L --> M["📋 계획 리드<br/>요구사항 분석 및 작업 계획"]
    M --> N["작업 분배 및 수정 파일 충돌 확인"]

    N --> O{"워커 배정 방식"}
    O -->|고정| P["지정 모델 선택"]
    O -->|우선순위| Q["사용 가능한 모델 순차 선택"]
    O -->|잔여량 우선| R["AI 사용량 기반 자동 선택"]

    P --> S["Herdr<br/>독립 워커 세션 실행"]
    Q --> S
    R --> S

    subgraph Workers["⚙️ 백그라운드 병렬 작업"]
        direction LR
        T["Codex 워커<br/>코드 수정 및 자체 검증"]
        U["Gemini 워커<br/>코드 수정 및 자체 검증"]
        V["추가 워커<br/>코드 수정 및 자체 검증"]
    end

    S --> T
    S --> U
    S --> V

    T --> W["변경 내역 및 검증 결과 수집"]
    U --> W
    V --> W

    W --> X["🔍 독립 검토 리드<br/>코드 리뷰 및 변경 결과 검증"]

    X -->|추가 수정 필요| N
    X -->|사용자 판단 필요| Y["🧠 오케스트레이터<br/>기존 대화로 질문 전달"]
    M -->|요구사항 확인 필요| Y

    Y --> Z["👤 사용자 답변"]
    Z --> M

    X -->|검증 통과| AA["🧠 오케스트레이터<br/>최종 결과 보고"]

    AA --> AB["AInteractive<br/>수정 결과 및 변경 내역 표시"]
    AB --> AC["👤 사용자 최종 검증"]

    AC -->|추가 피드백| C
    AC -->|해결| AD["✅ 작업 완료"]

    classDef user fill:#17365D,stroke:#60A5FA,color:#DBEAFE
    classDef orchestrator fill:#3B2463,stroke:#A78BFA,color:#EDE9FE
    classDef lead fill:#10483C,stroke:#34D399,color:#D1FAE5
    classDef worker fill:#153B50,stroke:#38BDF8,color:#E0F2FE
    classDef scheduler fill:#493517,stroke:#FBBF24,color:#FEF3C7
    classDef complete fill:#14532D,stroke:#4ADE80,color:#DCFCE7

    class A,B,C,Z,AB,AC user
    class E,F,Y,AA orchestrator
    class L,M,N,X lead
    class S,T,U,V,W worker
    class G,H,I,J,K,O,P,Q,R scheduler
    class AD complete
```

## 실행 설정

홈에서는 프로젝트 옆 **연필 버튼**을 누릅니다. 프로젝트 안에서는 댓글 패널 상단의 **프로젝트 설정**을 누르면 같은 실행 설정이 모달로 열립니다. 작성 중인 댓글과 미리보기를 유지한 채 **설정 저장**을 누르고 프로젝트 승인 코드를 입력할 수 있습니다.

| 항목 | 기본값 | 변경할 수 있는 내용 |
| --- | --- | --- |
| 오케스트레이터 | 연결한 Codex 대화의 설정 | 모델과 추론 강도 |
| 리드 | Codex | Codex 또는 Gemini, 모델과 추론 강도 |
| 작업 워커 | Codex 1개 고정 | Codex·Gemini 후보와 순서, 모델과 추론 강도 |
| 프로젝트 동시 실행 한도 | 리드 1개, 리드당 워커 1개 | 각각 1~8개 |
| 전체 동시 실행 한도 | 리드 2개, 워커 3개 | 이 Mac에서 실행하는 전체 프로젝트에 각각 1~8개 |

Gemini를 선택하면 기본 모델은 **Gemini Neon High**입니다. Gemini의 추론 강도는 모델 이름에 포함됩니다. 워커 배정 방식은 다음 세 가지입니다.

- **고정**은 지정한 워커 하나를 사용합니다.
- **우선순위**는 목록에서 실행 가능한 첫 워커를 선택합니다.
- **잔여량 우선**은 확인된 잔여량이 가장 많은 후보를 선택합니다. 조회된 한도 중 가장 낮은 잔여 비율을 사용하며, 동률이면 초기화가 빠른 후보를 우선합니다. 모든 후보의 잔여량이 미상이면 목록 순서를 따릅니다.

홈이나 프로젝트 화면에서 **전체 동시 실행 한도**를 펼쳐 값을 바꾼 뒤 **전체 한도 저장**을 누르세요. 모델 설정은 새 댓글부터 적용됩니다. 동시 실행 한도는 다음 작업을 시작할 때부터 적용되며, 한도를 낮춰도 진행 중인 작업은 계속됩니다. [프로젝트 설정과 기본값](docs/registration.md)

### 작업이 대기할 때

서버는 리드와 워커를 시작하기 전에 실행 한도, CPU 사용률, 가용 메모리, 메모리 압력, 스왑 증가량과 파일 충돌을 확인합니다. 리드 자리가 남아 있어도 시스템 부하가 높으면 새 작업이 대기합니다. 실행 현황에서 대기 사유를 확인하세요. 자원이 회복되거나 파일 예약이 풀리면 실행 가능한 작업부터 자동으로 시작합니다.

## 문제 해결

| 증상 | 확인할 내용 |
| --- | --- |
| 앱이 시작되지 않음 | `~/.local/bin/hc`와 `target/debug/ai-server`가 있는지, 4310·4311 포트를 다른 프로그램이 사용하는지 확인합니다. |
| 새 설정이 보이지 않음 | 빌드 후 실행 중인 서버가 이전 버전인지 확인합니다. 진행 중인 작업이 끝나면 서버를 새 버전으로 다시 시작하고 프로젝트 상단의 **앱 새로고침**을 누릅니다. |
| 화면에서 댓글을 달 수 없음 | 등록한 주소와 개발 서버의 호스트·포트를 대조하고 [연결 방법](docs/install.md)을 확인합니다. |
| 등록한 프로젝트의 코드가 수정되지 않음 | 개발 서버와 저장소 경로가 같은 프로젝트를 가리키는지, 수정할 파일이 Git에 커밋돼 있는지 확인합니다. |
| Gemini 미연결 또는 잔여량 알 수 없음 | `agy models`와 `agy usage --json`이 응답하는지 확인한 뒤 **실행 설정 → 새로고침**을 누릅니다. |
| 전달 불명 | 연결한 대화에서 접수 여부를 먼저 확인합니다. 접수되지 않은 경우에만 전달을 취소하고 재시도합니다. [전달 복구 절차](integrations/codex/README.md#보관과-복구) |

## 개발 및 검증

### 자동화 검사

빌드를 마친 뒤 저장소 루트에서 실행합니다. 브라우저 검사에는 Playwright의 Chromium이 필요하고, 이전 SQLite 데이터 호환성 검사에는 Python 3가 필요합니다. 예제 서버는 테스트가 별도로 실행합니다.

```sh
pnpm exec playwright install chromium
pnpm run check
pnpm test
pnpm run qa
```

`pnpm run qa`는 [브라우저에서 설정과 댓글 흐름](tests/rust-e2e.mjs)을 확인하고, [임시 Git 저장소에서 실제 서버·CLI·워커](tests/rust-workflow.mjs)를 연결합니다. AI 모델과 Herdr 호출에는 테스트 대역을 사용합니다. [미리보기](tests/rust-preview.mjs), [스타일](tests/rust-style.mjs), [기존 SQLite 데이터 호환성](tests/compat/check_v1.py)도 검사합니다.

### 로컬 실행 환경

| 항목 | 기본값 | 용도 |
| --- | --- | --- |
| `AINTERACTIVE_HOME` | `~/.ainteractive` | 프로젝트, 댓글, 작업 기록 |
| `AINTERACTIVE_WEB_PORT` | `4310` | 브라우저 관리 화면 |
| `AINTERACTIVE_PORT` | `4311` | 로컬 API |
| `AINTERACTIVE_CHROME` | macOS의 Google Chrome | 전용 창에서 사용할 브라우저 실행 파일 경로 |

데스크톱 앱은 기본 포트 4310·4311을 사용합니다. 브라우저에서 포트를 변경하면 개발용 플러그인의 `parentOrigin`도 관리 화면 주소에 맞추세요.

[설치와 연결](docs/install.md) · [프로젝트 등록](docs/registration.md) · [리드와 워커](docs/daemon.md) · [Codex 연동](integrations/codex/README.md) · [오케스트레이터 지침](integrations/codex/SKILL.md) · [검증 기록](docs/implementation-plan.md)
