<div align="center">

# AInteractive

## 方向を決めるのはあなた。仕上げは AI に。

**エージェントの管理を任せて、成果に集中しましょう。**

実現したいことを伝えてください。AInteractive が AI チームをまとめ、計画から実装、コードレビュー、検証まで進めます。

[English](../../README.md) · [한국어](README.ko.md) · **日本語** · [简体中文](README.zh-CN.md) · [Español](README.es.md)

</div>

AInteractive は、ローカルで開発中の Web アプリの画面からコードの修正を依頼できる macOS 用ツールです。要素を選んでコメントを残し、同じ場所で修正結果を確認できます。

### 計画 → 委任 → 確認

| 手順 | あなたの操作 | AInteractive の処理 |
| --- | --- | --- |
| 計画 | 画面上の要素を選び、希望の動作を書きます。 | 選択した要素と画面の情報を取得します。 |
| 委任 | コメントを投稿します。 | 担当ファイルを割り振り、変更内容をレビューして必要に応じて再修正を依頼します。 |
| 確認 | 依頼した場所で動作を試します。 | コメントの横に変更ファイルとチェック結果を表示します。 |

[ビルドと起動](#ビルドと起動) · [プロジェクトの接続](#プロジェクトの接続) · [サンプルを試す](guide.ja.md#サンプルを試す) · [作業フローの全体図を見る](guide.ja.md#仕組み)

## ビルドと起動

| 用途 | 必要なもの |
| --- | --- |
| macOS でのビルド | Git、[Xcode Command Line Tools](https://v2.tauri.app/start/prerequisites/)、[rustup](https://rustup.rs/)、[Node.js 26](https://nodejs.org/en/download)、[pnpm 10.33.3](https://pnpm.io/installation) |
| コメントの受け付けとジョブの実行 | ログイン済みの [Antigravity CLI](https://antigravity.google/docs/cli/headless/) または [Codex アプリ](https://developers.openai.com/codex/app/)と [Codex CLI](https://developers.openai.com/codex/cli/)、[Herdr Core](https://herdr.dev/core/) の `hc` |
| Gemini をリードやワーカーに使う場合 | ログイン済みの [Antigravity CLI](https://antigravity.google/docs/cli/) の `agy` |
| 専用ウィンドウでの接続 | Google Chrome または Chromium 系ブラウザ |

Codex アプリと Herdr は macOS の同じユーザーで実行してください。Codex のリードとワーカーには、ローカルで起動中の Codex デーモンの安定版 `0.179.0` 以上 `1.0.0` 未満が必要です。デスクトップアプリはサーバーの起動に `~/.local/bin/hc` を使います。

```sh
git clone https://github.com/MinhoKang/AInteractive.git
cd AInteractive
pnpm install --frozen-lockfile
rustup toolchain install 1.100.1 --profile minimal
rustup target add --toolchain 1.100.1 wasm32-unknown-unknown
cargo +1.100.1 install --locked --root tools --version 0.2.130 wasm-bindgen-cli -j1
pnpm run build
```

### macOS デスクトップアプリ

```sh
pnpm desktop:mac
open target/debug/bundle/macos/AInteractive.app
```

ビルドしたリポジトリは元の場所に残してください。次回からは [AInteractive.command](../../AInteractive.command) のダブルクリックで起動できます。

### ブラウザ

ブラウザを使う場合は `target/debug/ai-server` を実行して[管理画面](http://localhost:4310)を開きます。アプリがサーバーを起動済みなら URL を開くだけです。

## プロジェクトの接続

> **コメントを投稿すると実際のファイルが変更されることがあります。** コメント、返信、選択した要素の情報、関連する UI コードや差分が、選択した外部モデルに送信される場合があります。共有が許可されたプロジェクトだけを接続してください。ワーカーは書き込み前に元のファイルと Git の状態を確認します。コミット、プッシュ、デプロイは自分で判断して実行します。

1. いつもの方法で開発サーバーを起動し、対象プロジェクトのルートで `pwd -P` を実行して絶対パスを確認します。
2. 依頼を受け取る既存のスレッドを開きます。Gemini では `agy conversations list` で ID を確認します。Codex では macOS で **⌘ + ⌥ + L** を押して[スレッドのリンクをコピー](https://learn.chatgpt.com/docs/app/commands)します。`codex://threads/` の後ろの UUID だけを使います。
3. ホームでプロジェクト名、開発サーバーのアドレス（例：`http://localhost:5173`）、`src/` があるディレクトリの絶対パスを入力します。Codex または Gemini を選び、スレッド名と UUID を入力します。
4. 「登録して開く（등록 후 열기）」を押します。承認を求められたら、Herdr の `rs-app` セッションまたはサーバーのターミナルに表示されるコードを 5 分以内に入力して再送信します。
5. プロジェクトを開き、「接続済み（연결됨）」が表示されなければ「Chrome で接続（Chrome에서 연결）」を押すか、[プロキシまたは Vite プラグイン](guide.ja.md#画面で要素を選択する)を設定します。

## コメントから結果の確認まで

「閲覧（탐색）」で対象画面に移動し、「タスクを追加（작업 추가）」に切り替えます。同じルート上の最大 20 要素を 1 件のタスクにまとめられます。

ボタンを選び、「宛先が未選択の間は送信ボタンを無効にしてください」と書いて「追加（추가）」を押します。

「回答が必要（답변 필요）」ならスレッドで回答します。「確認依頼（검토 필요）」ならピンから変更ファイルとチェック結果を確認し、実際の画面を試して「タスクを完了（작업 완료）」を押します。

[プロジェクトの登録](guide.ja.md#プロジェクトの登録) · [実行設定](guide.ja.md#実行設定) · [トラブルシューティング](guide.ja.md#トラブルシューティング) · [開発と検証](guide.ja.md#開発と検証)
