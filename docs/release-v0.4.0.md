# Shellboy Services v0.4.0

## English

Changes since Services v0.3.0. The ACP bridge pairs with **Core v0.21.0 exactly (IPC 78)**.

| Change | Core requirement | Verification |
| --- | --- | --- |
| Paste images into ACP prompts ([#32]). The bridge saves the original bytes in the local app data directory, registers the batch as Core attachments, then sends the prompt text. An attachment refusal prevents the text from being sent. Audio is not supported. | Core v0.21.0 (IPC 78). | The scripted pairing checks attachment registration, retention on Resume, and Core's typed refusal. It does not verify Zed rendering. |
| Build the macOS release on `macos-latest`, while retaining the `aarch64-apple-darwin` target ([#37]). | None for the runner change. | Regular CI does not verify tag-triggered package publication or installation. |

The opt-in `shellboy-editor terminal` command ([#38]) is not included. Ordinary commands still run in the Thread shell. Real Zed and deployment testing are tracked separately in [#19].

## 日本語

Services v0.3.0 以降の変更です。ACP ブリッジは **Core v0.21.0（IPC 78）専用**です。

| 変更 | Core の要件 | 検証 |
| --- | --- | --- |
| ACP プロンプトに画像を貼り付けられます（[#32]）。元のバイト列をローカルのアプリデータディレクトリに保存し、画像をまとめて Core の添付として登録してから、プロンプトのテキストを送信します。添付が拒否された場合、テキストは送信しません。音声には対応しません。 | Core v0.21.0（IPC 78）。 | スクリプトでは添付登録、再開時の保持、Core の型付きエラーを確認します。Zed での描画は検証対象外です。 |
| macOS のリリースビルドに `macos-latest` を使用します。ビルド対象は `aarch64-apple-darwin` のままです（[#37]）。 | ランナーの変更には不要です。 | 通常の CI は、タグを起点とするパッケージの公開やインストールを検証しません。 |

明示的に使う `shellboy-editor terminal` コマンド（[#38]）は含まれていません。通常のコマンドは引き続き Thread のシェルで実行します。実際の Zed やデプロイ環境での確認は [#19] で別途追跡しています。

[#19]: https://github.com/tya5/shellboy-services/issues/19
[#32]: https://github.com/tya5/shellboy-services/issues/32
[#37]: https://github.com/tya5/shellboy-services/issues/37
[#38]: https://github.com/tya5/shellboy-services/issues/38
