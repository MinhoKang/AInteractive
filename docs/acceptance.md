# 댓글별 수정·검증 인수 시험 (이전 TypeScript v1 기록)

> [!NOTE]
> 아래 TypeScript/Fastify v1 실행 결과는 과거 기록입니다. 현재 Rust 버전은 [빌드](i18n/README.ko.md#빌드와-실행) 후 `pnpm run qa`로 다음 시험을 순서대로 실행합니다.
>
> - 브라우저 인수 시험은 `FIXTURE_SINGLE_PROCESS=1 node tests/rust-e2e.mjs`를 사용합니다.
> - v3·v2 격리 통합 시험은 `node tests/rust-workflow.mjs`를 사용합니다.
> - 프록시·미리보기 시험은 `node tests/rust-preview.mjs`를 사용합니다.
> - 스타일 검사는 `FIXTURE_SINGLE_PROCESS=1 node tests/rust-style.mjs`를 사용합니다.
> - SQLite v1 호환성 검사는 `python3 -B tests/compat/check_v1.py`를 사용합니다.
>
> 격리 통합 시험은 임시 홈과 일회용 Git 저장소에서 실제 Rust `ai-server`, `ai`, `ai-worker`, `ai-catalog`를 실행합니다. `codex`, `hc`, `agy`는 가짜 실행 파일입니다. 디버그 서버에 `AINTERACTIVE_TEST_RESOURCES=ready`를 지정하고 리드와 워커에는 Gemini Neon High를 명시합니다. 실제 모델이나 사용자 세션, 실제 부하에서의 자원 판단은 검증하지 않습니다.
>
> v3에서는 읽기 전용 접수, 직접 실행·완료 차단, 질문 알림과 답변, 실행 중인 리드와 워커 표시, 첫 수정의 검사 실패, 재작업 뒤 누적 diff와 해시, 최종 상태 알림을 확인합니다. 별도로 임시 DB에 기존 v2 대기 작업을 넣어 직접 수정과 독립 검토 절차가 유지되는지 확인합니다.

## 이전 TypeScript v1 시험 절차

AInteractive 루트에서 Node 26, 설치된 pnpm 의존성, Playwright Chromium을 사용한다. 기본 모드는 `hc run`을 대체해 정해진 두 제안을 사용한다.

```sh
FIXTURE_SINGLE_PROCESS=1 node --import tsx scripts/acceptance.ts
```

실제 워커 모드는 PATH에서 `hc`와 `codex`를 찾을 수 있고 Herdr와 로컬 Codex 데몬이 실행 중일 때 사용한다. 두 모드 모두 대화로 보내는 `codex queue` 요청은 가로챈다.

```sh
AINTERACTIVE_LIVE_WORKER=1 FIXTURE_SINGLE_PROCESS=1 node --import tsx scripts/acceptance.ts
```

실제 모드에서는 제품 CLI가 댓글마다 `hc run`으로 복사본의 `worker.ts`를 실행한다. 워커는 로컬 데몬에 읽기 전용 임시 세션을 요청하고 격리 조건을 검사한 뒤 합성 데모 원본과 댓글을 모델에 제공한다. 시험은 `hc wait`와 `hc get`으로 작업 경로와 종료 코드를 확인한다. 한 번 실행하면 워커를 최대 두 번 순차 호출하며 자동 재시도하지 않는다.

## 2026-12-22 실행 결과

실제 모드에서 두 워커가 모두 종료 코드 0으로 끝났고 두 댓글이 해결됐다. 기본 모드 재실행 결과도 같았다.

| 댓글      | Herdr 주소와 작업 이름                | 적용한 제안 원문 SHA-256                                           |
| --------- | ------------------------------------- | ------------------------------------------------------------------ |
| 검색 안내 | `t2t` · `ai-b61cfe44cc35aba4d46ac58c` | `c0afd4ecaa331c1958856fc0f94eb720ab9cc63306a80924035fd895fc27c962` |
| 보내기    | `t2v` · `ai-c595daadb824fa6c5276e752` | `e02d80b42990493274410037a42ce67d52a386fd6f4fb62f5ab8ed0ce06c908b` |

아래 값은 Chromium에서 읽은 검색창 `::placeholder`의 계산된 색상과 보내기 버튼의 비활성 상태다.

| 댓글 대상                              | 수정 전              | 수정 후                |
| -------------------------------------- | -------------------- | ---------------------- |
| 메시지 전달 검색 안내                  | rgb(217, 220, 225)   | rgb(98, 105, 120)      |
| 비교 대상인 초대장 전달 검색 안내      | rgb(98, 105, 120)    | rgb(98, 105, 120)      |
| 보내기 버튼 (선택 0개 / 1개 / 전송 중) | 활성 / 활성 / 비활성 | 비활성 / 활성 / 비활성 |

각 댓글을 Fastify API로 등록한 뒤 실제 인증 파일로 CLI의 `claim → launch → read → proposal → apply → verify → complete`를 실행했다. 제안 해시와 적용된 소스, 검증 중 상태, 확인 요청 상태의 변경 파일(`src/main.tsx`)과 전후 근거를 확인했다. 댓글별로 해결 API를 호출하고 목록에서 두 건 모두 해결됐는지 확인했다.

## 격리와 검증 범위

- 저장소 안의 임시 폴더로 서버 소스와 프로젝트 A를 복사한다. Fastify와 Vite는 각각 4313보다 큰 빈 루프백 포트를 사용한다. 브라우저 한 개로 두 댓글을 순서대로 처리한다.
- 실제 모드는 검토한 데모 A의 `main.tsx`와 `style.css` 해시를 고정한다. 예제 변경 시 파일을 재검토하고 해시와 허용 표현식을 함께 확인해야 한다.
- 적용 전에 제안 경로, 원본 해시, 치환 위치의 유일성, 제안 해시를 확인한다. 치환한 전체 파일이 해당 댓글의 색상 또는 비활성 조건만 바꾼 허용본과 정확히 일치해야 한다. 추가 코드나 질문이 오면 적용 전에 중단한다.
- 기존 대화 수신과 화면에서 핀 선택은 시험하지 않는다.
- 두 프로젝트의 원본 `src` 내용이 실행 전후 일치했다. 종료 시 서버와 브라우저를 닫고 인증 파일과 SQLite를 포함한 임시 폴더를 삭제하므로 전후 근거는 터미널 출력에서 확인한다.
