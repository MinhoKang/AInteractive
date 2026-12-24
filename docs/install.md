# 개발용 인스펙터 연결하기

## Tauri 앱에서 연결하기

[macOS 앱](i18n/README.ko.md#macos-데스크톱-앱)을 열면 등록된 `nowz-new`의 기본 구성(5173 → 5174)은 자동으로 시작합니다. 아래 수동 실행 단계는 생략하세요.

## 웹앱 탭에서 연결하기

기존 개발 서버 주소를 AInteractive에 등록하고 개발 서버를 다른 루프백 포트로 옮깁니다. 관리 화면을 실행한 상태에서 원래 주소를 프록시가 사용합니다. 브라우저 확장이나 전용 창은 필요 없습니다.

예를 들어 등록 주소가 `http://localhost:5173`인 NOWZ는 기존 Vite 개발 서버를 종료한 뒤 서로 다른 두 터미널에서 실행합니다.

```sh
# nowz-new
yarn dev --host 127.0.0.1 --port 5174 --strictPort
```

```sh
# AInteractive
target/debug/ai-server proxy http://localhost:5173 5174
```

[웹앱](http://localhost:4310)에서 프로젝트를 열고 ‘연결됨’이 뜨면 바로 ‘작업 추가’를 누르세요. 기존 탭은 미리보기를 새로고침합니다. 원래 주소로 직접 열면 기존 앱만 보입니다. 프록시는 iframe의 HTML 응답에만 인스펙터를 추가합니다. 서버를 다시 시작해도 등록 주소는 그대로 유지하세요.

등록된 로컬 HTTP 주소만 사용 가능합니다. 프록시는 원래 Host와 WebSocket을 유지하며 `127.0.0.1`의 지정된 포트로 전달합니다. 프록시가 켜진 동안에는 해당 포트에 같은 프로젝트의 개발 서버만 실행하세요. 원래대로 돌아가려면 두 프로세스를 중지한 다음 프로젝트에서 평소대로 개발 서버를 실행하세요.

## Chrome 전용 창

개발 서버를 평소대로 실행하고 AInteractive에 원래 주소를 등록하세요. 예를 들어 NOWZ는 `http://localhost:5173`을 사용합니다. AInteractive 프로젝트 화면에서 **Chrome에서 연결**을 누르면 새 창이 열립니다. 플러그인 설치나 개발 서버 재시작은 필요 없습니다.

- Rust 프록시는 루프백의 임시 포트에서 실행됩니다. Chrome 전용 프로필의 주소 해석 규칙으로 등록된 HTTP 개발 서버만 프록시에 연결합니다. 브라우저에 보이는 출처와 Host는 원래 주소입니다. 운영체제의 네트워크 설정과 평소 쓰는 Chrome 프로필은 바꾸지 않습니다.
- 전용 창은 기존 브라우저의 로그인을 가져오지 않습니다. 전용 Chrome 프로세스가 종료되면 프록시와 임시 프로필을 정리합니다. macOS에서 창을 닫은 뒤에도 실행 중이면 전용 Chrome을 종료하세요. 새 프로젝트를 등록하거나 개발 주소를 변경했다면 전용 창을 다시 여세요.
- 기본 실행 파일은 macOS Google Chrome입니다. 다른 Chromium 계열 브라우저를 사용하려면 서버 또는 실행기 시작 전에 `AINTERACTIVE_CHROME`에 실행 파일의 절대 경로를 지정하세요.
- iframe의 UTF-8 HTML 응답(최대 8 MiB)에 인스펙터를 한 번 삽입합니다. WebSocket을 포함한 개발 서버 요청을 원래 서버로 전달합니다. 프레임 정책, CSP, 로그인 제공자의 iframe 제한과 쿠키 정책은 그대로 적용됩니다. 비압축 HTML 응답이 필요합니다.
- 서버가 실행 중이면 `target/debug/ai-server preview`로도 Chrome 전용 창을 열 수 있습니다. `AInteractive.command`는 Tauri 앱을 엽니다. 이때 서버와 같은 `AINTERACTIVE_WEB_PORT`를 사용하세요. 한 프로젝트만 등록돼 있으면 해당 프로젝트가 바로 열립니다.

## Vite 플러그인으로 같은 브라우저에서 연결하기

[Rust 도구 설치](../README.md) 후 AInteractive 루트에서 관리 화면과 인스펙터를 WebAssembly로 빌드합니다.

```sh
nice -n 12 cargo +1.100.1 run -p xtask -- build-web
```

대상 프로젝트의 **개발 전용** Vite 설정에서 기존 플러그인 목록에 아래 항목을 추가합니다. 운영 설정과 번들에는 가져오기 경로와 연결 정보를 넣지 마세요.

```js
import { ainteractive } from "/Users/kmh/projects/AInteractive/packages/vite-plugin/index.mjs";

export default {
  plugins: [
    ainteractive({
      parentOrigin: "http://localhost:4310",
      staticSegments: ["library", "new-books"],
    }),
  ],
};
```

두 옵션 모두 생략할 수 있습니다. 기본 부모 출처는 `http://localhost:4310`입니다. 호스트와 포트까지 실제 관리 화면에 맞추세요. 대상 개발 서버를 다시 시작하고 AInteractive에 해당 서버의 출처를 등록합니다. 미리보기에서 **연결됨**이 표시되면 요소를 선택할 수 있습니다.

플러그인은 자기 위치를 기준으로 `../../public/pkg/inspector.js`와 `inspector_bg.wasm`을 읽습니다. **`index.mjs`만 복사하거나 옮기지 마세요.** 인스펙터를 변경하면 다시 빌드하고 대상 개발 서버를 재시작하세요. 프레임 정책이나 CSP로 연결이 막혀도 운영 보안 정책은 유지하세요.

## 경로와 핀 구분

- 기본 목록에 없는 경로 조각은 `:redacted`로 가리고 쿼리와 해시는 제외합니다. 가려진 경로에서는 핀을 자동으로 다시 연결하지 않습니다.
- `staticSegments`는 모든 경로에서 정확히 일치하는 공개 고정 단어만 추가합니다. 위 예시에서 `/library/new-books`는 유지되고 `/library/123`은 `/library/:redacted`가 됩니다. 영문 소문자로 시작하며 소문자, 하이픈, 밑줄만 최대 48자까지 허용합니다.
- 경로 위치나 단어의 의미는 판별할 수 없습니다. 사용자 이름, ID, 비밀값, 동적 슬러그를 등록하거나 현재 URL에서 목록을 만들지 마세요. 같은 단어를 동적 값으로도 쓰는 경우에는 추가하지 마세요.
- 같은 이름의 모달에는 서로 다른 고정 `data-ai-context`나 `data-ai-component`를 지정하세요. 요소에는 `data-ai-label`을 사용할 수 있습니다. 모두 개인 정보가 없는 정적 문구만 사용하세요. 저장한 컴포넌트 경로가 바뀌거나 후보가 중복되면 대상을 다시 선택해야 합니다.

## 파일 교체 후 확인

Vite 플러그인 방식을 사용하면 수정 적용 후 미리보기 페이지를 새로고침하세요. 개발 서버가 HTML 요청 시 `src/` 아래에서 이미 불러온 파일의 inode, 수정 시각, 크기를 대조해 변경된 파일의 변환 캐시를 무효화합니다. 라우트만 바꾸거나 모듈 URL을 직접 조회하면 이 검사가 실행되지 않습니다.
