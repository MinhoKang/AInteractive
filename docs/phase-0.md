# Phase 0 실험 기록

2026-12-22 · macOS Darwin 27.0.0 arm64 · Node.js 26.14.0 · Playwright 1.66.1

**쓰기 제한, 인증 회신, 실제 Chromium의 교차 출처 iframe 연결과 모의 로그인·모달 상태 검증이 모두 통과했다.** 제품 서버, 실제 계정, Codex 대화, Herdr 워커를 사용하지 않았다.

## 재현

워크스페이스 의존성과 호환 브라우저가 준비된 환경에서 순서대로 실행한다.

```sh
cd /Users/kmh/projects/AInteractive && node scripts/probe-local.mjs
cd /Users/kmh/projects/AInteractive && node scripts/probe-frame.mjs
```

첫 스크립트는 macOS의 sandbox-exec가 필요하다. 두 번째는 기본 Chromium을 사용한다. 기존 실행 파일을 지정하려면 PROBE_CHROMIUM 또는 PROBE_WEBKIT에 절대 경로를 설정한다. 각 실험은 scripts 아래 고유 임시 폴더를 만들고 종료 시 정리한다. HTTP 서버는 127.0.0.1의 임시 포트를 사용한다.

## 쓰기 제한 통과

부모가 임시 폴더 아래 allowed와 denied 양쪽에 같은 내용의 canary 파일을 생성했다. 자식 Node에 파일 쓰기를 기본 거부하고 allowed 하위만 허용했다. 허용 파일은 before에서 after로 변경됐고 금지 파일은 EPERM과 함께 before로 유지됐다. 포맷 후 재실행 결과도 일치했다.

단일 자식의 두 파일 쓰기만 확인했다. 읽기·네트워크 격리나 실제 Herdr 실행 계층의 권한을 보증하지 않는다. 제품에서는 워커가 변경안만 제출하고 서버가 실제 루트, 허용 목록, 경로 이탈과 원본 해시를 검증해야 한다.

## 인증 회신 통과

부모가 실행마다 새 토큰을 생성하고 자식 Node CLI에 환경 변수로 전달했다. 자식이 같은 댓글 ID와 started 상태를 POST /callback으로 전송했다. 잘못된 Bearer 토큰은 401, 올바른 토큰은 200을 받았다. 부모가 받은 본문은 정확히 한 건이며 자식이 응답 본문 일치도 확인했다. 실제 서버의 재전송·역순 처리나 토큰 만료는 별도 검증 대상이다.

## Chromium 프레임 검증 통과

캐시된 Playwright Chromium Headless Shell 1255(159.0.8154.6)에서 다음 명령으로 확인했다.

```sh
cd /Users/kmh/projects/AInteractive && FIXTURE_SINGLE_PROCESS=1 PROBE_CHROMIUM="$HOME/Library/Caches/ms-playwright/chromium_headless_shell-1255/chrome-headless-shell-mac-arm64/chrome-headless-shell" nice -n 15 node scripts/probe-frame.mjs
```

`FIXTURE_SINGLE_PROCESS=1`을 명시한 Chromium에서만 `--single-process`와 `--disable-gpu`를 사용한다. 이 모드는 로컬 합성 화면 검증 전용이다. 기본 실행과 WebKit에는 인자를 추가하지 않는다.

부모 `http://127.0.0.1:50359`와 iframe `http://127.0.0.1:50360`에서 부모가 받은 [로그인 여부, 모달 열림 여부]를 순서대로 확인했다.

| 동작                               | 부모가 받은 상태 |
| ---------------------------------- | ---------------- |
| 최초 연결과 세션 확인              | `[false,false]`  |
| iframe에서 로그인 클릭             | `[true,false]`   |
| 부모 새로고침 후 재연결            | `[true,false]`   |
| 열기 클릭 후 실제 dialog 표시 확인 | `[true,true]`    |

### 실험 조건과 이전 시도

서로 다른 임시 포트에서 부모와 예제 화면을 제공했다. 부모는 실제 창·출처·세션과 상태 형식을 검사한다. 예제는 sessionStorage로 모의 로그인을 유지하고 dialog를 연다.

- 기본 Chromium 1260 실행 파일이 없었다. 캐시의 Chromium 1255는 MachPortRendezvousServer 등록 오류 141로 SIGTRAP이 발생했고 WebKit 2370은 Abort trap 6으로 종료됐다. 별도 Chrome 실행과 내장 브라우저 연결도 실패했다.
- 보조 검사로 65519와 65520에서 HTTP로 받은 두 스크립트를 Node vm의 별도 문맥에서 실행했다. 창, 메시지 전달, 저장소와 dialog를 모의 처리했다. 초기 상태 [false,false], 로그인 후 및 문맥 재생성 후 [true,false], 모달 열기 후 [true,true]를 확인했다. 이 검사는 브라우저의 출처 강제나 실제 DOM 동작을 검증하지 않는다.
- 이번 통과 범위는 동일 호스트의 서로 다른 포트에서 실행한 단일 프로세스 Chromium이다. 기본 다중 프로세스 실행, 실제 계정 인증, 외부 쿠키와 프레임 정책은 확인하지 않았다.

실제 앱 대화 전달, 제한된 변경 적용과 원래 핀 회신은 오케스트레이터의 통합 인수에서 확인한다.
