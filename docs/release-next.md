# Shellboy Services next release (draft)

## English

Changes since Services v0.4.0. The planned ACP pairing is **Core v0.22.0 exactly**. Core v0.22.0 was not published when this draft was written. Services main still pairs with Core v0.21.0 (IPC 78); the held ACP branch expects IPC 79, subject to verification against the final Core release.

| Change | Core requirement | Verification |
| --- | --- | --- |
| **On main:** `shellboy-mcp` now reports `mcp_unsupported_protocol_version` consistently on stdio and Streamable HTTP, with the requested and selected revisions, and stops before making any tool request ([#9], `2667fd5`). Requesting `2025-11-25` and accepting supported older versions through `2024-11-05` already shipped. Streamable HTTP uses the selected version after initialization. | None for standalone MCP commands. | Scripted stdio and HTTP negotiation coverage; no new real-server compatibility claim. |
| **On main:** Run a command explicitly in the attached editor's terminal during an active ACP prompt with `shellboy-editor terminal -- COMMAND ...` ([#38], `a6fb49f` through `717aa8d`). It uses the editor's terminal environment and returns captured output and the exit result. `--detach` returns a terminal ID; stop it from the same session with `shellboy-editor terminal-stop ID`. An editor without the capability gets `no_terminal`. Ordinary commands stay in the Thread shell; no stdin control, fallback or automatic replay. | A matching ACP/Core pair and an editor that advertises ACP terminal support; no new Core feature is required. | Scripted ACP coverage includes creation, output and exit, cancellation, cleanup and missing capability. Real Zed behavior is tracked in [#19]. |
| **Pending landing:** On opening an ACP session with an editor channel, the bridge registers its editor guidance as a Thread component layer. Close removes only that session's registration, including after owner restart. Sessions without an editor channel get no layer; a registration failure logs a diagnostic without making the session unusable ([#40], [Core #531]). | Core v0.22.0, with the public `shellboy layer` CLI. | The held branch passed the scripted ACP suite locally against Core main (IPC 79), not a published artifact. Its [Linux and Windows CI] failed against the still-pinned v0.21.0. Paired release CI is pending. |
| **On main, verification only:** The independent localhost team trial again uses the released Studio/Core fixture pair. Follow-ups handle the owner hello at the WebSocket message boundary, make Python available across trial Unix users, and require peer transport closure in the OIDC drain witness ([#31], `285ea8d` through `c4f521d`). | The trial stays on Studio v0.8.0 and Core v0.21.0 (IPC 78). | These are trial changes, not shipped runtime behavior or production qualification. |

### Upgrade

Once compatible builds are published, upgrade Core and the ACP bridge together. Do not mix the old and new ACP/Core pairs. Verify `SHA256SUMS` before extracting bundles, and check that the editor launches the intended `shellboy-acp` against the intended Core data directory. Follow the [Core release notes] for owner data and migration guidance; Services does not perform that upgrade. Standalone MCP commands do not need the ACP/Core pairing.

### Verification

Verify the exact candidate on Linux, macOS and Windows, including the released-Core pairing jobs below. Record real Zed results separately under [#19]. Regular CI does not establish tag-triggered packaging, installation, publication, or coordinated deployment; verify those separately against the release artifacts.

### Maintainer Re-pin Plan (not performed)

1. Wait for the published Core `v0.22.0` tag and release. Verify [Core #531] and `shellboy layer --help` on the released CLI, confirm the final IPC, and verify `SHA256SUMS` entries for `shellboy-v0.22.0-x86_64-unknown-linux-gnu.tar.gz` and `shellboy-v0.22.0-x86_64-pc-windows-msvc.zip`.
2. Fetch Services `main` and rebase `task/services-40-acp-editor-layer` (draft baseline `e8da893064257d30d5a643f53f8e908589b135e5`) onto `origin/main`. Keep the layer lifecycle and tests. Check `src/bin/shellboy-acp.rs` (`IPC` and the mismatch message) and `tests/acp-client.py` (mock Core envelopes). The branch already uses IPC 79 and names Core v0.22.0. If the final IPC differs, use only the final value; do not accept legacy IPC or add feature detection.
3. Make one re-pin commit on the rebased #40 branch: change `.github/workflows/ci.yml` `ACP_CORE_TAG` from `v0.21.0` to `v0.22.0`, update the English and Japanese pairing references in `docs/acp-zed.md`, and include any final-tag IPC corrections. Both artifact download jobs inherit this variable; keep checksum verification and both scripts unchanged unless the final protocol fixtures require a correction. Leave `.github/workflows/team-trial.yml`, `.github/workflows/release.yml` and historical notes unchanged. In particular, do not re-pin the independent Studio/Core trial here.
4. Push the rebased #40 branch using a lease. Verify that Linux runs `tests/acp-client.py` and Windows runs `tests/acp-editor-windows.py` with the published artifacts; macOS runs locked Rust tests, not a pinned ACP script. Do not substitute untagged Core or skip tests. Land after CI and review, then update the pending entry and final IPC in these notes. Versioning, tagging and publication are separate actions.

## 日本語

Services v0.4.0 以降の変更です。次の ACP ブリッジは **Core v0.22.0 専用**となる予定です。この草案の時点では Core v0.22.0 は未公開です。Services の main は引き続き Core v0.21.0（IPC 78）と組み合わせます。保留中の ACP ブランチが前提とする IPC 79 は、最終的な Core の公開版で確認します。

| 変更 | Core の要件 | 検証 |
| --- | --- | --- |
| **main に反映済み:** `shellboy-mcp` は stdio と Streamable HTTP のどちらでも、非対応の版が選ばれた場合に要求・選択された版と `mcp_unsupported_protocol_version` を返し、ツールを呼ばずに終了します（[#9]、`2667fd5`）。`2025-11-25` の要求と `2024-11-05` までの対応旧版の受け入れは既に公開済みです。Streamable HTTP は初期化後も選択された版を使います。 | 単独の MCP コマンドには不要です。 | スクリプトで stdio と HTTP の交渉を確認します。実サーバーとの互換性を今回改めて確認したものではありません。 |
| **main に反映済み:** ACP プロンプトの実行中に `shellboy-editor terminal -- COMMAND ...` を明示的に使うと、接続中のエディターのターミナル環境で実行し、取得した出力と終了結果を返します（[#38]、`a6fb49f` から `717aa8d`）。`--detach` はターミナル ID を返し、同じセッションの `shellboy-editor terminal-stop ID` で停止できます。機能がないエディターでは `no_terminal` を返します。通常のコマンドは Thread のシェルで実行し、標準入力の操作、代替実行、自動再実行はありません。 | 対応する ACP/Core の組み合わせと、ACP ターミナル機能を提供するエディターが必要です。Core の追加機能は不要です。 | スクリプトで作成、出力、終了、取消、後処理、機能がない場合を確認します。実際の Zed での確認は [#19] で追跡します。 |
| **main への反映待ち:** エディターチャネル付きの ACP セッションを開くと、エディター向けの案内を Thread のコンポーネント層として登録します。Close 時はオーナー再起動後でも、そのセッションの登録だけを削除します。チャネルがなければ登録せず、登録失敗時は診断を記録してセッションを継続します（[#40]、[Core #531]）。 | 公開 CLI の `shellboy layer` を含む Core v0.22.0。 | Core main（IPC 79）とのローカル ACP 試験は通過しました。公開版との試験ではありません。v0.21.0 を固定したままの [Linux と Windows の CI][Linux and Windows CI] は失敗しており、公開版との試験は未実施です。 |
| **main に反映済み（検証のみ）:** 公開済み Studio/Core を使う独立した localhost チーム試験を復旧しました。WebSocket メッセージ境界での owner hello の読み取り、試験用 Unix ユーザーからの Python の利用、OIDC 停止試験での対向側の通信終了確認も修正しました（[#31]、`285ea8d` から `c4f521d`）。 | 試験は Studio v0.8.0 と Core v0.21.0（IPC 78）のままです。 | 試験の変更であり、配布する Services の実行時動作や本番環境の検証結果ではありません。 |

### アップグレード

対応するビルドが公開されたら、Core と ACP ブリッジを一緒に更新してください。新旧の組み合わせは混在させないでください。展開前に `SHA256SUMS` を照合し、エディターが目的の `shellboy-acp` を起動し、目的の Core データディレクトリに接続することを確認してください。オーナーのデータと移行については [Core リリースノート][Core release notes] に従ってください。Services はそのアップグレードを行いません。単独の MCP コマンドには ACP/Core の組み合わせは不要です。

### 検証

対象コミットを Linux、macOS、Windows で確認し、以下の公開 Core と組み合わせる試験も実行します。実際の Zed での結果は [#19] に別途記録します。タグからのパッケージ作成、インストール、公開、同時リリース後の配備は通常の CI では確認できないため、公開物で別途検証します。

### メンテナー向け固定先変更手順（未実施）

1. Core `v0.22.0` のタグとリリースの公開を待ちます。[Core #531] と公開 CLI の `shellboy layer --help`、最終 IPC、および `shellboy-v0.22.0-x86_64-unknown-linux-gnu.tar.gz` と `shellboy-v0.22.0-x86_64-pc-windows-msvc.zip` の `SHA256SUMS` を確認します。
2. Services の最新 `main` を取得し、`task/services-40-acp-editor-layer`（草案時点は `e8da893064257d30d5a643f53f8e908589b135e5`）を `origin/main` にリベースします。層の登録・削除とその試験を保持します。`src/bin/shellboy-acp.rs` の `IPC` と不一致時の表示、および `tests/acp-client.py` の模擬 Core 応答を確認します。ブランチは既に IPC 79 と Core v0.22.0 を指定しています。最終 IPC が異なる場合は最終版だけに合わせ、旧 IPC の受け入れや機能の自動判定は追加しません。
3. リベース後の #40 ブランチで一つのコミットにまとめます。`.github/workflows/ci.yml` の `ACP_CORE_TAG` を `v0.21.0` から `v0.22.0` に変更し、`docs/acp-zed.md` の英語・日本語の組み合わせ表記と、最終 IPC に合わせて必要な箇所を更新します。二つの CI ダウンロードジョブは同じ変数を参照します。チェックサムの照合と試験経路を維持します。`.github/workflows/team-trial.yml`、`.github/workflows/release.yml`、過去のリリースノートは変更しません。独立した Studio/Core 試験は今回の固定先変更の対象外です。
4. リベース済み #40 ブランチを lease 付きで push します。公開 Core を使う Linux の `tests/acp-client.py` と Windows の `tests/acp-editor-windows.py` を確認します。macOS はロックファイルに従って Rust 試験を実行し、公開 Core に固定した ACP スクリプトは実行しません。タグのない Core での代用や試験の省略はしません。CI とレビューの後に main に反映し、この草案の保留表記と最終 IPC を更新します。バージョン変更、タグ付け、公開は別作業です。

[#9]: https://github.com/tya5/shellboy-services/issues/9
[#19]: https://github.com/tya5/shellboy-services/issues/19
[#31]: https://github.com/tya5/shellboy-services/issues/31
[#38]: https://github.com/tya5/shellboy-services/issues/38
[#40]: https://github.com/tya5/shellboy-services/issues/40
[Core #531]: https://github.com/tya5/shellboy/issues/531
[Core release notes]: https://github.com/tya5/shellboy/blob/main/docs/release-v0.22.0.md
[Linux and Windows CI]: https://github.com/tya5/shellboy-services/actions/runs/46868010801
