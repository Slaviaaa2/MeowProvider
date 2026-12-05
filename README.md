# MeowProvider

ローカル推論エンジン（llama.cpp / Strata / vLLM / SGLang / Ollama / 任意のコマンド / リモートAPI）を
**1つのエンドポイント・1つのAPIキー・1つのリクエストログ**の後ろにまとめる、Rust + GPUI 製のデスクトップアプリ。

```
client ──► http://127.0.0.1:8800/v1  (MeowProvider gateway: 認証・ルーティング・上書き・記録)
                 ├─► llama-server   :18000
                 ├─► strata serve   :18001
                 └─► https://remote.example.com
```

## 構成: バックグラウンドサービス + ウィンドウ

Gateway・エンジン・GPU 監視は **常駐サービス**（`meow-provider daemon`）が持ち、ウィンドウはそれを操作・監視するだけ。
ウィンドウを閉じても Gateway とエンジンは動き続け、もう一度開けば同じ状態（ログ・リクエスト履歴）が見える。

```
meow-provider daemon  ← systemd --user: meow-provider.service（ログイン時に自動起動）
  ├─ gateway :8800 / engines / nvidia-smi
  └─ control socket $XDG_RUNTIME_DIR/meow-provider.sock (0600, JSON lines)
        ▲
meow-provider (window) ── 状態を差分同期して表示、操作を送る
```

- ウィンドウ起動時にユニット `~/.config/systemd/user/meow-provider.service` を書き（常に最新ビルドを指す）、`enable --now` で起動する。
  手書きのユニット（先頭に `# Managed by MeowProvider` が無いもの）は上書きしない。
- サービスが実行するのは AppImage ではなく、そのビルドのバイナリのコピー `~/.local/share/meow-provider/bin/meow-provider`（FUSE マウントを常駐させないため）。
  新しいビルドを起動するとコピーが差し替わり、Settings → Service に「Update on restart」が出る（再起動で切り替え。動作中のエンジンは止まる）。
- systemd が無い環境・debug ビルド・`MEOW_PROVIDER_SERVICE=detached` の場合は、独立セッションのプロセスとして起動する（ログは `~/.local/share/meow-provider/service.log`）。
- Settings → Service で状態確認・再起動（新しいビルドへの切り替え）・停止。停止すると全エンジンも止まる。
- CLI: `systemctl --user status|restart|stop meow-provider`、ログは `journalctl --user -u meow-provider`。自動起動をやめるなら `systemctl --user disable meow-provider`。
- エンジンはサービスの環境（systemd ユーザーマネージャの `PATH` など）で起動する。シェルでだけ通している `PATH` に依存するなら実行ファイルを絶対パスで指定する。

## できること

| 画面 | 内容 |
| --- | --- |
| Overview | 統一エンドポイントとキー、稼働数・リクエスト数・生成トークン・平均レイテンシ、GPU (nvidia-smi)、最近のリクエスト |
| Engines | エンジンの追加/編集/複製/削除、起動・停止・再起動、PID・メモリ・稼働時間、stdout/stderr のライブログ |
| Requests | ゲートウェイを通った全リクエストの本文・レスポンス・ストリーム復元テキスト・ヘッダ・TTFB・tok/s |
| Ports | エンジン/ゲートウェイの割り当てと衝突検出、マシン上の全 LISTEN ポートと所有プロセス |
| Settings | サービスの状態/再起動/停止、待受アドレス、APIキー発行/無効化、フォールバック先、Swap モード、記録設定、テーマ |

### ゲートウェイ（エンジン手前のワンクッション）

- **認証**: `Authorization: Bearer <key>` か `x-api-key: <key>`。キーはクライアントごとに発行・無効化でき、エンジンには渡らない（必要ならエンジン別の *Upstream API key* に差し替えて送る）。
- **ルーティング**: リクエストの `model` をエンジンの *Model names* と照合。`/engines/<id>/...` で直接指定も可。該当なしならフォールバックエンジン → 稼働中が1つだけならそこへ。
- **Request overrides**: エンジンごとに JSON をリクエスト本文へマージ（例 `{"temperature": 0.6}`、`null` でフィールド削除）。
- **Start on demand / Swap mode**: リクエストが来たら停止中のエンジンを起動して Ready まで待つ。Swap モードでは他のエンジンを止めてから起動（VRAM 1枚運用向け）。
- **Idle stop**: Start on demand のエンジンは *Idle stop*（分）を設定すると、その時間リクエストが無ければ停止し、次のリクエストで再び起動する。ストリーミング中など処理中のリクエストがある間は止めない。
- `GET /v1/models` は全エンジンのモデル名を集約して返す。`/health` は認証不要。
- OpenAI 互換・Anthropic 互換 (`/v1/messages`) どちらも素通しで中継し、SSE からテキストと usage を復元して記録。

## ビルド

```bash
cargo build --release          # target/release/meow-provider
cargo test                     # ユニット + ゲートウェイ結合テスト
packaging/build-appimage.sh    # target/MeowProvider-<ver>-x86_64.AppImage
```

起動するたびに `~/.local/share/applications/meow-provider.desktop`（とアイコン）を自動で書き、アプリメニューから
**最新ビルド**が起動できるようにする。既存エントリがより新しいビルドを指していれば触らず、マーカー
(`X-MeowProvider-Managed`) の無い手書きエントリも上書きしない。debug ビルドは登録しない。
`meow-provider --register-desktop` で登録だけ行って終了（`build-appimage.sh` は最後にこれを実行する）。

AppImage はシステムの GPU ドライバ・Wayland/X11・fontconfig をそのまま使う（ライブラリは同梱しない）。
ビルドした glibc より古いディストリでは動かない。

## エンジン設定のメモ

- **llama.cpp**: `llama-server -m <model> --host --port --alias <最初のモデル名>` + 追加引数。
- **Strata**: `strata serve --profile <run config> --host --port`。run config は `~/.local/state/strata/launch/*.json` から候補表示。`--engine mock` を追加引数に入れると GPU なしで動作確認できる。
- **vLLM / SGLang / Ollama**: それぞれの serve コマンドを組み立てる（Ollama は `OLLAMA_HOST` で待受指定）。
- **Custom**: 実行ファイル + 追加引数のみ。`{port}` `{host}` `{model}` `{alias}` を置換。
- **Remote**: プロセスを持たず Base URL へ中継するだけ。
- ポート欄を空にすると 18000–18999（設定で変更可）から空きを自動割当して保存する。
- エンジンは独立プロセスグループで起動し、停止時は SIGTERM → 15秒後 SIGKILL。サービス停止時（SIGTERM 含む）も全エンジンを停止する。

## ファイル

- 設定: `~/.config/meow-provider/config.json`（APIキーを含むので 0600 で保存。書くのはサービスだけ）
- サービス: `~/.config/systemd/user/meow-provider.service`、制御ソケット `$XDG_RUNTIME_DIR/meow-provider.sock`
- リクエストログ（Settings → Write to disk 有効時）: `~/.local/share/meow-provider/requests.jsonl`

## クレジット

- UI: [GPUI](https://github.com/zed-industries/zed) / [GPUI Kit](https://github.com/longbridge/gpui-kit)
- フォント: [Geist / Geist Mono](https://github.com/vercel/geist-font)（SIL OFL 1.1、`assets/fonts/LICENSE.txt`）
- アイコン: [Lucide](https://lucide.dev)（ISC）
