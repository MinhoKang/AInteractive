# TypeScript SQLite v1 → Rust 서버 호환성 검사

기존에 빌드한 `target/debug/ai-server`와 SQLite JSON 함수를 지원하는 Python 3이 필요하다. 로컬 포트 4810과 4811을 비워 두고 다음 명령을 실행한다.

```sh
cd /Users/kmh/projects/AInteractive && nice -n 12 python3 -B tests/compat/check_v1.py
```

검사는 `tests/compat/.ainteractive/` 아래에 임시 홈과 예제 저장소를 만든다. 서버의 `HOME`, `AINTERACTIVE_HOME`, `TMPDIR`은 이 임시 홈을 가리킨다. 서버의 `PATH`에는 호출을 기록하는 가짜 `codex`와 상태 확인용 가짜 `hc`만 둔다. 검사 종료 시 임시 홈을 지운다. 실제 앱 대화 수신과 워커 실행은 검증 범위에서 제외한다.

## 데이터 출처

`tests/compat/ts-v1.sql`은 Node 26의 `node --import tsx`로 기존 `apps/server/src/store.ts`의 `Store`를 호출해 만든 합성 DB에서 추출했다. UUID와 시각을 고정하고 작업 인증용 난수로 0을 채운 32바이트를 사용했다. 첫 댓글은 `enqueue → claim → event(in_progress) → event(verifying) → event(review_required) → action(resolve)` 순서로 처리했고 두 번째 댓글은 `enqueue`까지만 실행했다.

SQL에는 스키마 버전, 생성 열, 인덱스, 프로젝트와 두 댓글의 원본 해시 및 이벤트가 들어 있다. 인증 원문은 저장하지 않았다. 실행 시 프로젝트와 작업 스냅샷의 `__TEST_ROOT__`를 임시 저장소 경로로 바꾼다. TS의 `original`은 `projectId`, `body`, `selection`을 순서대로 JSON 직렬화한 SHA-256이므로 경로를 바꿔도 유지된다.

## 통과 기준

- 웹 포트에서 기존 프로젝트 매핑, 해결 핀, 대상, 이벤트, 파일 및 검증 결과가 일치한다.
- 내부 API는 인증 누락과 오인증에 401을 반환하고 TS에서 만든 합성 인증값을 허용한다. CSRF 토큰이 없는 댓글 등록은 403으로 거절한다.
- 두 댓글을 각각 같은 ID와 내용으로 다시 등록하면 기존 댓글을 그대로 반환한다. 해결 댓글의 본문을 바꿔 같은 ID로 보내면 409를 반환한다.
- 첫 실행에서 대기 댓글만 지정된 합성 대화로 한 번 전달한다. 서버를 종료하고 같은 DB로 다시 시작하면 `dispatched`가 `uncertain`으로 바뀐다. 두 댓글의 시도 횟수는 각각 1이고 가짜 전달 기록은 두 실행을 합쳐 한 건이다.
