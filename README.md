<div align="center">

# AInteractive

## You direct. AI delivers.

**Stop managing agents. Start directing outcomes.**

Tell your AI team what you want. AInteractive coordinates planning, implementation, code review, and verification.

**English** · [한국어](docs/i18n/README.ko.md) · [日本語](docs/i18n/README.ja.md) · [简体中文](docs/i18n/README.zh-CN.md) · [Español](docs/i18n/README.es.md)

</div>

AInteractive is a macOS tool for requesting code changes directly on a running local web app. Select an element, add a task, and review the result in the same place.

![Clicking a button, dragging across two buttons, refining a multi-selection, then checking and completing one task](docs/evidence/workflow-en.gif)

**Click** to pick one element or **drag** across a group. Hold **⌘** or **Ctrl** to toggle individual elements or add another region, then press **Enter** to write one task for the selection.

*Recorded in English with a sample project and simulated agents. The demo improves the search hint and disables Send until a group is selected.*

### Plan → Delegate → Review

| Step | You | AInteractive |
| --- | --- | --- |
| Plan | Pick an element and describe the change. | Captures the selected element and page context. |
| Delegate | Add a task. | Assigns files to workers, reviews the changes, and requests revisions as needed. |
| Review | Try the change where you requested it. | Shows the changed files and check results in the bottom panel. |

[Build and run](#build-and-run) · [Connect your project](#connect-your-project) · [Try the demo](docs/guide.md#try-the-demo) · [View the full workflow diagram](docs/guide.md#how-it-works)

## Build and run

| Task | Requirements |
| --- | --- |
| Build on macOS | Git, [Xcode Command Line Tools](https://v2.tauri.app/start/prerequisites/), [rustup](https://rustup.rs/), [Node.js 26](https://nodejs.org/en/download), [pnpm 10.33.3](https://pnpm.io/installation) |
| Receive tasks and run jobs | Sign in to [Antigravity CLI](https://antigravity.google/docs/cli/headless/) or to both the [Codex app](https://developers.openai.com/codex/app/) and [Codex CLI](https://developers.openai.com/codex/cli/). Install `hc` from [Herdr Core](https://herdr.dev/core/). |
| Use Gemini as a lead or worker | Sign in to `agy` from [Antigravity CLI](https://antigravity.google/docs/cli/). |
| Connect through a dedicated browser window | Google Chrome or another Chromium-based browser |

Run the Codex app and Herdr under the same macOS user account. Codex leads and workers require a running local Codex daemon with a stable version of at least `0.179.0` and below `1.0.0`. The desktop app uses `~/.local/bin/hc` to start the server.

```sh
git clone https://github.com/MinhoKang/AInteractive.git
cd AInteractive
pnpm install --frozen-lockfile
rustup toolchain install 1.100.1 --profile minimal
rustup target add --toolchain 1.100.1 wasm32-unknown-unknown
cargo +1.100.1 install --locked --root tools --version 0.2.130 wasm-bindgen-cli -j1
pnpm run build
```

### macOS desktop app

```sh
pnpm desktop:mac
open target/debug/bundle/macos/AInteractive.app
```

Keep the repository where you built it. Next time, double-click [AInteractive.command](AInteractive.command).

### Browser

To use the browser instead, run `target/debug/ai-server` and open the [dashboard](http://localhost:4310). Skip the command if the app already started the server.

## Language

English is the default. On the project home screen, open **Settings → Language**. In a workspace, open **Project settings → App settings → Language**. Choose English, 한국어, 日本語, 简体中文 or Español. The change takes effect immediately and is remembered separately in the desktop app and each browser profile.

## Connect your project

> **Adding a task can change real files.** The external models you select may receive task descriptions, replies, details about selected elements, relevant UI code, and diffs. Only connect projects you can share with those providers. Workers check the original files and their Git status before writing. You decide when to commit, push, or deploy.

1. Start your project's dev server as usual. Run `pwd -P` in the project root to get its absolute path.
2. Open the conversation that should receive requests. For Gemini, find the ID with `agy conversations list`. For Codex, press **⌘ + ⌥ + L** on macOS to [copy the thread link](https://learn.chatgpt.com/docs/app/commands). Keep only the UUID after `codex://threads/`.
3. On the home screen, click **Register project** and enter the project name, dev server origin (e.g. `http://localhost:5173`), and absolute path to the folder containing `src/`. Select Codex or Gemini and enter the conversation title and UUID.
4. Click **Register and open**. If prompted, enter the code from Herdr’s `rs-app` session or the server terminal within five minutes and submit again.
5. Open the project. If **Connected** is missing, click **Connect in Chrome** or set up the [proxy or Vite plugin](docs/guide.md#enable-element-selection).

## From task to review

Navigate to the screen and click **Add task**. A single task can cover up to 20 elements on the same route.

For example, select the search field and the **Send** button. Write “Darken the search hint. Disable Send until I select a group.” Click **Add**.

For **Needs input**, answer in the linked thread. For **Ready for review**, open the pin, review **Task history** and **Checks** in the bottom panel, try the UI, then click **Mark as done**.

[Register the project](docs/guide.md#register-the-project) · [Execution settings](docs/guide.md#execution-settings) · [Troubleshooting](docs/guide.md#troubleshooting) · [Development and verification](docs/guide.md#development-and-verification)
