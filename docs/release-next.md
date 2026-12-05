# Shellboy Services v0.6.0

## English

Changes since Services v0.5.1.

Core CLI contract: 1. Minimum Core release: v0.24.0. The release pairing is pinned to Core v0.24.0 (tag commit `c8d015c87c386e3cf4df1dc77e91a198d7dd0c63`, native IPC 95).

- **Send images and files from an ACP prompt** ([#45](https://github.com/tya5/shellboy-services/issues/45)). The ACP bridge passes images and binary embedded resources to Core with the original bytes. Core admits and stores the attachments with the message; Services keeps no copy. If Core refuses an attachment, the prompt is not resent as text. Existing saved ACP images remain readable until you remove them.
- **Upgrade Core without waiting for a Services IPC repin** ([#62](https://github.com/tya5/shellboy-services/issues/62), following [#59](https://github.com/tya5/shellboy-services/issues/59) and [#61](https://github.com/tya5/shellboy-services/issues/61)). ACP checks the required Core CLI contract on every command rather than comparing native IPC numbers itself. The Core executable and the running owner for the selected data directory must still match on native IPC.
- **Use an Obsidian vault in Shellboy** ([#6](https://github.com/tya5/shellboy-services/issues/6)). The new recipe shows how to use the official Obsidian CLI and register the vault as a Docs source in Core. It does not add a Services vault store or indexer.
- **Use Core's terminal-agent guide** ([#56](https://github.com/tya5/shellboy-services/issues/56), [#60](https://github.com/tya5/shellboy-services/issues/60)). The guide for joining a Shellboy team from a terminal agent now ships with Core instead of the Services recipe archive.
- **Clearer ACP replies and History.** The bridge keeps definite refusals separate from uncertain write outcomes and does not automatically resend. Saved assistant text replays separately from provisional progress, tool output and operational notices.

### Upgrade and verification

Use Core v0.24.0 or a newer Core that supports CLI contract 1, and run the matching owner before connecting ACP. Check `SHA256SUMS` before extracting release archives. Standalone MCP commands do not require this ACP pairing.

The release workflow requires a published stable Core pin and verifies the required CLI contract against the paired executable. CI checks locked Rust dependencies on Linux, macOS and Windows and runs scripted ACP and editor checks against the exact pairing. These checks do not establish installation or real Zed or Obsidian desktop behavior.

## 日本語

Services v0.5.1 以降の変更です。必要な Core CLI 契約は 1、最小 Core リリースは v0.24.0 です。リリースの組み合わせは Core v0.24.0（タグのコミット `c8d015c87c386e3cf4df1dc77e91a198d7dd0c63`、ネイティブ IPC 95）に固定します。

- **ACP のプロンプトから画像やファイルを送信**（[#45](https://github.com/tya5/shellboy-services/issues/45)）。ACP ブリッジは画像と埋め込みバイナリリソースを元のバイト列のまま Core に渡します。添付の受け付けとメッセージに紐づく保存は Core が行い、Services はコピーを保持しません。添付が拒否されても、テキストだけで再送しません。以前保存した ACP 画像は削除するまで参照できます。
- **Services の IPC ピン更新を待たずに Core を更新**（[#62](https://github.com/tya5/shellboy-services/issues/62)、[#59](https://github.com/tya5/shellboy-services/issues/59)・[#61](https://github.com/tya5/shellboy-services/issues/61) からの変更）。ACP はネイティブ IPC 番号を比較する代わりに、コマンドごとに必要な Core CLI 契約を確認します。Core 実行ファイルと指定したデータディレクトリで稼働するオーナーのネイティブ IPC は、引き続き一致が必要です。
- **Shellboy から Obsidian の保管庫を利用**（[#6](https://github.com/tya5/shellboy-services/issues/6)）。公式 Obsidian CLI の使い方と、保管庫を Core の Docs ソースとして登録する手順をレシピに追加しました。Services 独自の保管庫ストアやインデクサーは追加していません。
- **ターミナルエージェントのガイドを Core に移動**（[#56](https://github.com/tya5/shellboy-services/issues/56)、[#60](https://github.com/tya5/shellboy-services/issues/60)）。ターミナルのエージェントから Shellboy チームに参加するためのガイドは、Services のレシピアーカイブではなく Core に同梱されます。
- **ACP の応答と履歴を明確化。** 確実な拒否と結果を確認できない書き込みを区別し、自動再送はしません。保存済みのモデル回答は、途中経過、ツール出力、動作通知とは分けて再生します。

### アップグレードと検証

Core v0.24.0、または CLI 契約 1 に対応した新しい Core を使用し、ACP の接続前に対応するオーナーを起動してください。アーカイブを展開する前に `SHA256SUMS` を照合してください。単独の MCP コマンドにはこの ACP の組み合わせは不要です。

リリースワークフローは公開済みの安定版 Core を要求し、指定の実行ファイルが必要な CLI 契約に対応していることを確認します。CI は Linux、macOS、Windows でロックファイルに従って Rust のチェックを行い、正確な組み合わせで ACP とエディターのスクリプト試験を実施します。インストールや、実際の Zed・Obsidian デスクトップでの動作を確認するものではありません。
