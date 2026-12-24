# AInteractive guide

[← Back to README](../README.md)

[Try the demo](#try-the-demo) · [Connect your project](#connect-your-project) · [From task to review](#from-task-to-review) · [Execution settings](#execution-settings) · [Troubleshooting](#troubleshooting) · [Development and verification](#development-and-verification) · [How it works](#how-it-works)

AInteractive opens in English. To change languages, open **Settings → Language** on the project home screen or **Project settings → App settings → Language** in a workspace. Korean labels appear in parentheses below. The sample projects keep their own interface language.

## Before you start

Each developer builds AInteractive on their own Mac and connects their AI accounts and local repositories. The desktop app and browser share a local server. By default, it stores project registrations, comments, and job history in `~/.ainteractive`. Each Mac has its own comments and queue.

**Adding a task can change real files.** The external models you select may receive task descriptions, replies, details about selected elements, relevant UI code, and diffs. Only connect projects you can share with those providers. Workers check the original files and their Git status before writing. You decide when to commit, push, or deploy.

[Build and run](../README.md#build-and-run)

`pnpm run build` creates `ai-server`, `ai`, `ai-worker`, and `ai-catalog` in `target/debug/` and builds the dashboard and element inspector as WebAssembly in `public/pkg/`.

### macOS desktop app

On subsequent launches, you can double-click [AInteractive.command](../AInteractive.command). If the server is down, the app starts it in the `rs-app` Herdr session. Closing the window leaves the server running. Reopening the app reconnects to it.

The app is signed for local development. **Keep the repository where you built it.** The app looks there for the server binary, web assets, and job instructions. To use another Mac, build it again on that Mac.

If you have one registered project, the app opens it directly. Click the AInteractive logo at the top left to return home and add another project.

### Browser

```sh
target/debug/ai-server
```

Leave the terminal open and visit the [dashboard](http://localhost:4310). If the desktop app already started the server, just open that URL. Once built, the server and dashboard run without Node.js.

## Try the demo

Both React demos include the Vite plugin for element selection. In a new terminal, run the following from the repository root.

```sh
(cd fixtures/project-a && pwd -P)
pnpm fixtures
```

Copy the path printed by the first command into **Local repository path (로컬 저장소 경로)** for **모래 서재**. The second command starts both development servers.

| Project | Dev server | Folder |
| --- | --- | --- |
| 모래 서재 | `http://127.0.0.1:4312` | [fixtures/project-a](../fixtures/project-a) |
| 초록 정원 | `http://127.0.0.1:4313` | [fixtures/project-b](../fixtures/project-b) |

1. Open a local thread in the Codex app to receive demo requests. [Register the project](#register-the-project) using the details for **모래 서재**.
2. Open **모래 서재** in AInteractive and look for **Connected (연결됨)**. In **Browse (탐색)** mode, click **Demo login (데모 로그인)**, then **Forward message (메시지 전달)**.
3. Click **Add task (작업 추가)** and select **Send (보내기)**. Write “Disable Send when no chat rooms are selected. Enable it when at least one is selected.” Click **Add (추가)**.
4. When the job finishes, compare the button with zero rooms selected and with one selected. Review the files and check results under **Task history (작업 기록)** and **Checks (검증 결과)**, then click **Mark as done (작업 완료)**.

This demo consumes AI quota and edits files in `fixtures/project-a/src/`. To exercise the workflow without calling a model, run the [automated checks](#automated-checks).

## Connect your project

### Register the project

1. Start your project's dev server as usual. Run `pwd -P` in the project root to get its absolute path.
2. Open the conversation that should receive requests. For Gemini, find the ID with `agy conversations list`. For Codex, press **⌘ + ⌥ + L** on macOS to [copy the thread link](https://learn.chatgpt.com/docs/app/commands). Keep only the UUID after `codex://threads/`.
3. On the AInteractive home screen, fill in **Register project (프로젝트 등록)** using the table below. You can leave execution settings at their defaults.
4. Click **Register and open (등록 후 열기)**. If prompted, enter the one-time approval code from the server and submit again. The code expires after five minutes.

| Field | Value |
| --- | --- |
| Project name (프로젝트 이름) | A name you'll recognize in the app |
| Dev server URL (개발 서버 주소) | The origin without a path, such as `http://localhost:5173`. Match the server's hostname, including the choice of `localhost` or `127.0.0.1`. |
| Local repository path (로컬 저장소 경로) | Absolute path to the directory containing your project's `src/` |
| Orchestrator agent (오케스트레이터 에이전트) | Codex or Gemini |
| Thread title (대화 제목) | Title of the thread you opened |
| Thread ID (대화 ID) | The 36-character UUID of the conversation |

**Where to find the approval code** depends on how you started the server. For an automatic desktop launch, open the `rs-app` session in Herdr. For a manual launch, check the terminal running `ai-server`.

### Enable element selection

Open the project and look for **Connected (연결됨)** above the preview. If you can see the page but can't select elements, choose one of these methods.

| Setup | How to connect |
| --- | --- |
| Keep your dev server as is | Click **Connect in Chrome (Chrome에서 연결)**. The new window uses a separate profile, so you may need to sign in again. |
| Work inside the desktop app | Move the dev server to another port and run the AInteractive proxy at the registered origin. |
| Manage your own Vite config | Follow the [example config](../fixtures/project-a/vite.config.mjs) to add the [development plugin](../packages/vite-plugin/index.mjs). Adjust the import path to your checkout and restart Vite. |

For example, if you registered `http://localhost:5173`, run the dev server on `127.0.0.1:5174`. In another terminal, run this command from the AInteractive root.

```sh
target/debug/ai-server proxy http://localhost:5173 5174
```

The proxy adds the inspector to the preview HTML. See the [connection guide](install.md) for port settings and browser restrictions.

<details>
<summary>Automatic startup for NOWZ development</summary>

If you register `nowz-new` from the same parent directory as AInteractive at `http://localhost:5173`, the desktop app starts the dev server (5174) and proxy (5173). You'll need the Node.js version in `.nvmrc`, Yarn, and a Doppler login. Check the `nowz-dev-5174` and `nowz-proxy-5173` sessions in Herdr for logs. Start other projects' dev servers yourself.

</details>

## From task to review

Navigate to the screen and click **Add task (작업 추가)**. A single task can cover up to 20 elements on the same route.

| Action | Control |
| --- | --- |
| Select an element or area | Click or drag |
| Add or remove elements | Hold ⌘ or Ctrl and click to toggle an element, or drag with the modifier to add an area |
| Confirm | Click **Write task (작업 작성)** or press Enter inside the preview |
| Cancel | Press Esc |

Enter an optional **Task title (작업명)** and the requested changes in **Task description (작업 내용)**. Click **Add (추가)** to pin the task and send it to the connected conversation.

1. The **orchestrator** receives the request in the linked Codex or Gemini thread and delegates it to a lead. Questions and the final report return to that thread.
2. The **lead** reviews the code and available resources and assigns each worker a separate set of files.
3. Each **worker** checks the original files and records its changes. The lead reviews the diff and check results and requests revisions if needed.
4. For **Needs input (답변 필요)**, answer in the linked thread. For **Ready for review (검토 필요)**, open the pin, review **Task history (작업 기록)** and **Checks (검증 결과)** in the bottom panel, try the UI, then click **Mark as done (작업 완료)**.

Workers look under the registered root's `src/` for UI files related to the selection. They read up to 16 files and 64,000 bytes total per pass. They stop writing if a target file has uncommitted changes before the first edit or changes unexpectedly during the job. See [supported files, review, and recovery](daemon.md).

## Execution settings

Click the settings icon next to a project on the home screen, or open **Project settings (프로젝트 설정)** in the workspace toolbar. In the dialog, click **Save settings (설정 저장)** and enter the project approval code. The preview and task draft stay open.

| Setting | Default | Options |
| --- | --- | --- |
| Orchestrator | Codex | Codex or Gemini, conversation, model, and reasoning effort |
| Lead | Codex | Codex or Gemini, model, and reasoning effort |
| Workers | One fixed Codex worker | Codex and Gemini candidates, order, model, and reasoning effort |
| Project concurrency | 1 lead, 1 worker per lead | 1–8 each |
| Global concurrency | 2 leads, 3 workers | 1–8 each across all projects on this Mac |

Use **Model settings → Refresh (모델 설정 → 새로고침)** to check the connection before selecting an orchestrator. If you switch agents, enter the new conversation title and ID. Choose the lead and workers separately.

Gemini defaults to **Gemini Neon High**. If that model is missing from the orchestrator list, the first model is selected. Gemini model names include the reasoning effort. Choose a worker assignment policy.

- **Fixed (고정)** uses one designated worker.
- **Priority (우선순위)** picks the first available worker in the list.
- **Most quota remaining (잔여량 우선)** compares each candidate's lowest known remaining percentage across its usage limits and picks the highest. Ties favor the earliest reset. If all quotas are unknown, list order wins.

Under **App settings (전체 설정)**, expand **Global concurrency limits (전체 동시 실행 한도)**, edit the limits, and click **Save limits (전체 한도 저장)**. Model changes apply to new tasks. Concurrency limits take effect at the next job start. Lowering a limit leaves running jobs alone. See [project settings and defaults](registration.md).

### When a job is queued

Before starting a lead or worker, the server checks concurrency, CPU usage, available memory, memory pressure, swap growth, and file conflicts. High load can delay a job even with a free lead slot. Check the execution status for the reason. Eligible jobs start automatically as resources recover or file reservations clear.

## Troubleshooting

| Symptom | What to check |
| --- | --- |
| The app won't start | Check that `~/.local/bin/hc` and `target/debug/ai-server` exist and that ports 4310 and 4311 are free. |
| New settings are missing | An older server may still be running after a build. Let active jobs finish, restart with the new binary, then click **Reload app (앱 새로고침)** at the top of the project. |
| You can't add a task | Check the registered host and port against the dev server and review the [connection methods](install.md). |
| The project code doesn't change | Check that the server and repository path point to the same project and the target files are committed to Git. |
| Gemini is disconnected or quota is unknown | Check that `agy models` and `agy usage --json` respond, then click **Model settings → Refresh (모델 설정 → 새로고침)**. |
| Delivery unknown (전달 불명) | Check the linked thread first. Cancel and retry only if the request never arrived. See [delivery recovery](../integrations/codex/README.md#보관과-복구). |

## Development and verification

### Automated checks

After building, run these commands from the repository root. Browser checks require Playwright's Chromium. Legacy SQLite compatibility checks require Python 3. The tests start their own demo servers.

```sh
pnpm exec playwright install chromium
pnpm run check
pnpm test
pnpm run qa
```

`pnpm run qa` checks [settings and tasks in a browser](../tests/rust-e2e.mjs) and runs the [real server, CLI, and worker in a temporary Git repository](../tests/rust-workflow.mjs). It uses test doubles for AI models and Herdr. It also checks [previews](../tests/rust-preview.mjs), [styles](../tests/rust-style.mjs), and [legacy SQLite compatibility](../tests/compat/check_v1.py).

### Local environment

| Variable | Default | Purpose |
| --- | --- | --- |
| `AINTERACTIVE_HOME` | `~/.ainteractive` | Projects, tasks, and job history |
| `AINTERACTIVE_WEB_PORT` | `4310` | Browser dashboard |
| `AINTERACTIVE_PORT` | `4311` | Local API |
| `AINTERACTIVE_CHROME` | Google Chrome on macOS | Browser executable for the dedicated window |

The desktop app uses ports 4310 and 4311. If you change the dashboard port for browser use, update the development plugin's `parentOrigin` to match the dashboard origin.

## How it works

[← Back to README](../README.md)

This example shows several workers running in parallel. The actual number depends on the scope of the job and the concurrency limits.

```mermaid
flowchart TD
    A["👤 User"] --> B["AInteractive<br/>Live development preview"]
    B --> C["Select elements and add a task"]
    C --> D["Page and component context<br/>+ user request"]

    D --> E["🧠 Orchestrator<br/>Codex or Gemini"]
    E --> F["Receive request and delegate to server"]
    F --> G["AInteractive job scheduler"]

    G --> H["Read project model settings"]
    H --> I["Check AI usage and system resources"]
    I --> J{"Ready to run?"}

    J -->|Low resources or limit reached| K["Job queue"]
    K --> I

    J -->|Ready| L["Herdr<br/>Start a separate lead session"]

    L --> M["📋 Planning lead<br/>Analyze request and plan work"]
    M --> N["Assign work and check for file conflicts"]

    N --> O{"Worker selection"}
    O -->|Fixed| P["Use designated model"]
    O -->|Priority| Q["Pick first available model"]
    O -->|Most quota remaining| R["Choose by remaining quota"]

    P --> S["Herdr<br/>Start separate worker sessions"]
    Q --> S
    R --> S

    subgraph Workers["⚙️ Parallel background jobs"]
        direction LR
        T["Codex worker<br/>Edit and check code"]
        U["Gemini worker<br/>Edit and check code"]
        V["Additional worker<br/>Edit and check code"]
    end

    S --> T
    S --> U
    S --> V

    T --> W["Collect diffs and check results"]
    U --> W
    V --> W

    W --> X["🔍 Independent review lead<br/>Review code and verify changes"]

    X -->|Revisions needed| N
    X -->|User decision needed| Y["🧠 Orchestrator<br/>Ask in the linked thread"]
    M -->|Clarification needed| Y

    Y --> Z["👤 User reply"]
    Z --> M

    X -->|Checks passed| AA["🧠 Orchestrator<br/>Report final results"]

    AA --> AB["AInteractive<br/>Show results and diffs"]
    AB --> AC["👤 User verifies the result"]

    AC -->|More feedback| C
    AC -->|Resolve| AD["✅ Job complete"]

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

[Installation](install.md) · [Project registration](registration.md) · [Leads and workers](daemon.md) · [Codex integration](../integrations/codex/README.md) · [Orchestrator instructions](../integrations/codex/SKILL.md) · [Verification log](implementation-plan.md)
