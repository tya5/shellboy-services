# Shellboy Services v0.5.0

## English

Changes since Services v0.4.0. The ACP bridge pairs with **Core v0.22.0 exactly (IPC 80)**, tag commit `5e8fdd1`. The ACP editor instruction layer ([#40]) is not in this release.

| Change | Core requirement | Verification |
| --- | --- | --- |
| `shellboy-mcp` now reports `mcp_unsupported_protocol_version` consistently on stdio and Streamable HTTP, with the requested and selected revisions, and stops before making any tool request ([#9], `2667fd5`). Requesting `2025-11-25` and accepting supported older versions through `2024-11-05` already shipped. Streamable HTTP uses the selected version after initialization. | None for standalone MCP commands. | Scripted stdio and HTTP negotiation coverage; no new real-server compatibility claim. |
| Run a command explicitly in the attached editor's terminal during an active ACP prompt with `shellboy-editor terminal -- COMMAND ...` ([#38], `a6fb49f` through `717aa8d`). It uses the editor's terminal environment and returns captured output and the exit result. `--detach` returns a terminal ID; stop it from the same session with `shellboy-editor terminal-stop ID`. An editor without the capability gets `no_terminal`. Ordinary commands stay in the Thread shell; no stdin control, fallback or automatic replay. | A matching ACP/Core pair and an editor that advertises ACP terminal support; no new Core feature is required. | Scripted ACP coverage includes creation, output and exit, cancellation, cleanup and missing capability. Real Zed behavior is tracked in [#19]. |
| **Verification only:** The independent localhost team trial again uses the released Studio/Core fixture pair. Follow-ups handle the owner hello at the WebSocket message boundary, make Python available across trial Unix users, and require peer transport closure in the OIDC drain witness ([#31], `285ea8d` through `c4f521d`). | The trial stays on Studio v0.8.0 and Core v0.21.0 (IPC 78). | These are trial changes, not shipped runtime behavior or production qualification. |

### Upgrade

Once compatible builds are published, upgrade Core and the ACP bridge together. Do not mix the old and new ACP/Core pairs. Verify `SHA256SUMS` before extracting bundles, and check that the editor launches the intended `shellboy-acp` against the intended Core data directory. Follow the [Core release notes] for owner data and migration guidance; Services does not perform that upgrade. Standalone MCP commands do not need the ACP/Core pairing.

### Verification

CI runs locked Rust tests on Linux, macOS and Windows. Linux runs the scripted ACP suite and Windows runs the scripted editor suite with checksum-verified Core v0.22.0 release binaries. Real Zed results are tracked separately in [#19]. Regular CI does not establish tag-triggered packaging, installation, publication, or coordinated deployment.

## 日本語

Services v0.4.0 以降の変更です。ACP ブリッジは **Core v0.22.0（IPC 80）専用**です（タグのコミットは `5e8fdd1`）。ACP のエディター向け指示レイヤー（[#40]）はこのリリースに含まれません。

| 変更 | Core の要件 | 検証 |
| --- | --- | --- |
| `shellboy-mcp` は stdio と Streamable HTTP のどちらでも、非対応の版が選ばれた場合に要求・選択された版と `mcp_unsupported_protocol_version` を返し、ツールを呼ばずに終了します（[#9]、`2667fd5`）。`2025-11-25` の要求と `2024-11-05` までの対応旧版の受け入れは既に公開済みです。Streamable HTTP は初期化後も選択された版を使います。 | 単独の MCP コマンドには不要です。 | スクリプトで stdio と HTTP の交渉を確認します。実サーバーとの互換性を今回改めて確認したものではありません。 |
| ACP プロンプトの実行中に `shellboy-editor terminal -- COMMAND ...` を明示的に使うと、接続中のエディターのターミナル環境で実行し、取得した出力と終了結果を返します（[#38]、`a6fb49f` から `717aa8d`）。`--detach` はターミナル ID を返し、同じセッションの `shellboy-editor terminal-stop ID` で停止できます。機能がないエディターでは `no_terminal` を返します。通常のコマンドは Thread のシェルで実行し、標準入力の操作、代替実行、自動再実行はありません。 | 対応する ACP/Core の組み合わせと、ACP ターミナル機能を提供するエディターが必要です。Core の追加機能は不要です。 | スクリプトで作成、出力、終了、取消、後処理、機能がない場合を確認します。実際の Zed での確認は [#19] で追跡します。 |
| **検証のみ:** 公開済み Studio/Core を使う独立した localhost チーム試験を復旧しました。WebSocket メッセージ境界での owner hello の読み取り、試験用 Unix ユーザーからの Python の利用、OIDC 停止試験での対向側の通信終了確認も修正しました（[#31]、`285ea8d` から `c4f521d`）。 | 試験は Studio v0.8.0 と Core v0.21.0（IPC 78）のままです。 | 試験の変更であり、配布する Services の実行時動作や本番環境の検証結果ではありません。 |

### アップグレード

対応するビルドが公開されたら、Core と ACP ブリッジを一緒に更新してください。新旧の組み合わせは混在させないでください。展開前に `SHA256SUMS` を照合し、エディターが目的の `shellboy-acp` を起動し、目的の Core データディレクトリに接続することを確認してください。オーナーのデータと移行については [Core リリースノート][Core release notes] に従ってください。Services はそのアップグレードを行いません。単独の MCP コマンドには ACP/Core の組み合わせは不要です。

### 検証

CI では Linux、macOS、Windows でロックファイルに従って Rust の試験を実行します。Linux では ACP のスクリプト試験、Windows ではエディターのスクリプト試験に、チェックサムを照合した Core v0.22.0 の公開バイナリを使います。実際の Zed での確認は [#19] で別途追跡します。通常の CI ではタグからのパッケージ作成、インストール、公開、同時リリース後の配備は確認しません。

[#9]: https://github.com/tya5/shellboy-services/issues/9
[#19]: https://github.com/tya5/shellboy-services/issues/19
[#31]: https://github.com/tya5/shellboy-services/issues/31
[#38]: https://github.com/tya5/shellboy-services/issues/38
[#40]: https://github.com/tya5/shellboy-services/issues/40
[Core release notes]: https://github.com/tya5/shellboy/blob/v0.22.0/docs/release-v0.22.0.md
