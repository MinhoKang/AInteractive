<div align="center">

# AInteractive

## 你定方向，AI 来实现。

**把管理 AI 智能体的工作交出去，专注于结果。**

说出你想要的改变。AInteractive 会协调 AI 团队完成规划、实现、代码审查和验证。

[English](../../README.md) · [한국어](README.ko.md) · [日本語](README.ja.md) · **简体中文** · [Español](README.es.md)

</div>

AInteractive 是一款 macOS 开发工具。你可以在本地运行的 Web 应用中选中元素，留下评论来请求修改代码，然后在原处查看结果。

### 规划 → 委派 → 验收

| 步骤 | 你来做什么 | AInteractive 如何处理 |
| --- | --- | --- |
| 规划 | 选中页面上的元素，描述期望的行为。 | 获取所选元素和页面的信息。 |
| 委派 | 发布一条评论。 | 分配待修改的文件，审核变更，必要时要求返工。 |
| 验收 | 在提出请求的位置试用新功能。 | 在评论旁显示变更文件和检查结果。 |

[构建与运行](#构建与运行) · [接入自己的项目](#接入自己的项目) · [试用示例](guide.zh-CN.md#试用示例) · [查看完整工作流程图](guide.zh-CN.md#工作原理)

## 构建与运行

| 用途 | 所需工具 |
| --- | --- |
| 在 macOS 上构建 | Git、[Xcode Command Line Tools](https://v2.tauri.app/start/prerequisites/)、[rustup](https://rustup.rs/)、[Node.js 26](https://nodejs.org/en/download)、[pnpm 10.33.3](https://pnpm.io/installation) |
| 接收评论和执行任务 | 已登录的 [Antigravity CLI](https://antigravity.google/docs/cli/headless/) 或 [Codex 应用](https://developers.openai.com/codex/app/)和 [Codex CLI](https://developers.openai.com/codex/cli/)，以及 [Herdr Core](https://herdr.dev/core/) 的 `hc` |
| 使用 Gemini 担任负责人或执行者 | 已登录的 [Antigravity CLI](https://antigravity.google/docs/cli/) 的 `agy` |
| 通过专用浏览器窗口连接 | Google Chrome 或其他基于 Chromium 的浏览器 |

请使用同一个 macOS 用户账号运行 Codex 应用和 Herdr。使用 Codex 担任负责人或执行者时，本地 Codex 守护进程必须正在运行，且稳定版版本号需大于等于 `0.179.0`、小于 `1.0.0`。桌面应用通过 `~/.local/bin/hc` 启动服务器。

```sh
git clone https://github.com/MinhoKang/AInteractive.git
cd AInteractive
pnpm install --frozen-lockfile
rustup toolchain install 1.100.1 --profile minimal
rustup target add --toolchain 1.100.1 wasm32-unknown-unknown
cargo +1.100.1 install --locked --root tools --version 0.2.130 wasm-bindgen-cli -j1
pnpm run build
```

### macOS 桌面应用

```sh
pnpm desktop:mac
open target/debug/bundle/macos/AInteractive.app
```

请保留构建时的仓库路径。下次可双击 [AInteractive.command](../../AInteractive.command) 启动。

### 浏览器

使用浏览器时，运行 `target/debug/ai-server` 并打开[管理界面](http://localhost:4310)。如果桌面应用已启动服务器，直接打开该地址即可。

## 接入自己的项目

> **发布评论可能会修改实际文件。** 你选择的外部模型可能会收到评论、回复、所选元素的信息、相关 UI 代码和变更内容。请只接入允许与相应服务商共享的项目。执行者会在写入前检查原始文件及其 Git 状态。由你决定何时提交、推送和部署。

1. 用平时的命令启动项目的开发服务器。在项目根目录执行 `pwd -P` 获取绝对路径。
2. 打开用于接收请求的已有对话。使用 Gemini 时，运行 `agy conversations list` 查看对话 ID。使用 Codex 时，在 macOS 上按 **⌘ + ⌥ + L** [复制对话链接](https://learn.chatgpt.com/docs/app/commands)，只保留 `codex://threads/` 后面的 UUID。
3. 在首页输入项目名称、开发服务器地址（如 `http://localhost:5173`）和包含 `src/` 的目录的绝对路径。选择 Codex 或 Gemini，填写对话标题和 UUID。
4. 点击“注册并打开（등록 후 열기）”。如需授权，请在 5 分钟内输入 Herdr 的 `rs-app` 会话或服务器终端中显示的授权码并重新提交。
5. 打开项目。如果没有显示“已连接（연결됨）”，点击“在 Chrome 中连接（Chrome에서 연결）”或配置[代理或 Vite 插件](guide.zh-CN.md#启用元素选择)。

## 从发布评论到验收

在“浏览（탐색）”模式下进入目标页面，切换到“添加任务（작업 추가）”。一条评论可关联同一路由下的最多 20 个元素。

选中按钮，输入“在选择收件人之前禁用发送按钮”，然后点击“添加（추가）”。

显示“需要回复（답변 필요）”时，在关联的对话中回答。显示“请确认（검토 필요）”时，打开标记，查看变更文件和检查结果，实际操作界面后点击“完成任务（작업 완료）”。

[注册项目](guide.zh-CN.md#注册项目) · [执行设置](guide.zh-CN.md#执行设置) · [常见问题](guide.zh-CN.md#常见问题) · [开发与验证](guide.zh-CN.md#开发与验证)
