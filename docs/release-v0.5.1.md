# Shellboy Services v0.5.1

## English

Changes since Services v0.5.0. The ACP bridge for this release targets **Core v0.23.0 (IPC 85)**, tag commit `13acccebad46d7a4c522f27839230b1d0f8e8b63`.

| Change | Core requirement | Verification |
| --- | --- | --- |
| Every Services binary archive and the recipes archive include the same `THIRD-PARTY-NOTICES.html` at the archive root ([#42](https://github.com/tya5/shellboy-services/issues/42)). The report uses reviewed license text from the locked release dependency graph. | None for the notice. | Release assembly checks the member and its bytes in every archive before writing `SHA256SUMS` and creating the draft. |
| When an ACP session opens with a usable editor channel, `shellboy-acp` registers Services' editor guidance as a Thread component layer ([#40](https://github.com/tya5/shellboy-services/issues/40)). Without a usable channel it does not register. Close and orderly disconnect retire only that session's registration; unresolved registration or retirement is reported rather than retried or cleaned up broadly. | The matching Core release and its public `shellboy layer` CLI. | The scripted ACP suite covers channel-less sessions, session-scoped retirement, and missing receipts on Close and disconnect. Real Zed is tracked in [#19](https://github.com/tya5/shellboy-services/issues/19). |

### Upgrade

Once both builds are published, update Core and the ACP bridge together. Do not mix old and new ACP/Core pairs. Verify `SHA256SUMS` before extracting, and confirm that your editor launches the intended `shellboy-acp` against the intended Core data directory. Standalone MCP commands do not require the ACP/Core pairing.

### Verification

CI runs locked Rust tests on Linux, macOS, and Windows. Linux runs the scripted ACP suite and Windows runs the scripted editor suite against checksum-verified binaries from the pinned Core release. These checks do not establish tagged archive contents, installation, publication, or real Zed behavior.

## 日本語

Services v0.5.0 以降の変更です。このリリースの ACP ブリッジは **Core v0.23.0（IPC 85）** 向けです（タグのコミットは `13acccebad46d7a4c522f27839230b1d0f8e8b63`）。

| 変更 | Core の要件 | 検証 |
| --- | --- | --- |
| Services の全バイナリアーカイブとレシピアーカイブのルートに、同一の `THIRD-PARTY-NOTICES.html` を収録します（[#42](https://github.com/tya5/shellboy-services/issues/42)）。ロックされたリリース依存関係に対して確認済みのライセンス本文を掲載します。 | 通知ファイルには不要です。 | リリースの組み立て時に全アーカイブの該当ファイルと内容を照合してから、`SHA256SUMS` を生成し、ドラフトを作成します。 |
| 利用可能なエディターチャネルで ACP セッションを開くと、`shellboy-acp` は Services のエディター向け案内を Thread のコンポーネント層として登録します（[#40](https://github.com/tya5/shellboy-services/issues/40)）。利用可能なチャネルがなければ登録しません。Close または正常な切断時には、そのセッションの登録だけを解除します。登録や解除を確認できない場合は、再試行や一括削除をせず、エラーを報告します。 | 対応する Core リリースと公開 CLI `shellboy layer`。 | ACP のスクリプト試験で、チャネルのないセッション、セッション単位の解除、Close・切断時の応答未確認を確認します。実際の Zed での確認は [#19](https://github.com/tya5/shellboy-services/issues/19) で追跡します。 |

### アップグレード

対応するビルドが両方とも公開されたら、Core と ACP ブリッジを一緒に更新してください。新旧の組み合わせは混在させないでください。展開前に `SHA256SUMS` を照合し、エディターが目的の `shellboy-acp` を起動して、目的の Core データディレクトリに接続することを確認してください。単独の MCP コマンドには ACP/Core の組み合わせは不要です。

### 検証

CI では Linux、macOS、Windows でロックファイルに従って Rust の試験を実行します。Linux の ACP スクリプト試験と Windows のエディタースクリプト試験には、対応する Core リリースのチェックサム照合済みバイナリを使用します。これらの試験は、タグから作成したアーカイブの内容、インストール、公開、実際の Zed での動作を確認するものではありません。
