# Shellboy Services v0.4.0

## English

Draft notes for changes since Services v0.3.0, based on Services main at
`f640c42579ffd457d184cca1472de487947e1a97`. The planned ACP pairing is
**Core v0.21.0 exactly (IPC 78)**. The draft does not change the pin or update
Core.

| Change | Core requirement | Scripted and real-world evidence |
| --- | --- | --- |
| The macOS release build now uses `macos-latest`, the same runner label as CI, while retaining the `aarch64-apple-darwin` target ([#37]). | None for the runner change. | [Hosted baseline CI] passed on Ubuntu, macOS, and Windows. That does not verify the tag-triggered release build. |

Pending (not on this baseline):

- [#32]: Pin the ACP bridge and its CI checks to released Core v0.21.0, then land pasted-image support. Images use Core attachments; audio is not included.
- [#38]: Include the opt-in `shellboy-editor terminal` command only if it lands before the release cut. Ordinary commands stay in the Thread shell.

The baseline run does not qualify the v0.4.0 candidate, the new Core pairing,
published packages, installed binaries, or the Studio desktop bundle. Real Zed
verification is tracked separately in [#19].

## 日本語

Services v0.3.0 以降の変更をまとめた下書きです。基準は Services main の
`f640c42579ffd457d184cca1472de487947e1a97` です。ACP ブリッジは
**Core v0.21.0（IPC 78）専用**とする予定です。この下書きでは固定先を変更せず、
Core も更新しません。

| 変更 | Core の要件 | スクリプト検証・実機確認 |
| --- | --- | --- |
| macOS のリリースビルドは CI と同じ `macos-latest` を使います。ビルド対象は `aarch64-apple-darwin` のままです（[#37]）。 | ランナーの変更には不要です。 | [基準ソースのホスト試験][Hosted baseline CI]は Ubuntu、macOS、Windows で合格しました。タグを起点とするリリースビルドはこの試験の対象外です。 |

保留中（基準ソースには未収録）：

- [#32]：ACP ブリッジと CI の検証先を公開済みの Core v0.21.0 に固定したうえで、貼り付け画像への対応を取り込みます。画像は Core の添付機能を使い、音声には対応しません。
- [#38]：明示的に使う `shellboy-editor terminal` コマンドは、リリース候補の確定前に取り込まれた場合のみ含めます。通常のコマンドは引き続き Thread のシェルで実行します。

基準ソースの試験は、v0.4.0 のリリース候補、新しい Core との組み合わせ、公開パッケージ、
インストール済みバイナリー、Studio デスクトップへの同梱を検証したものではありません。
実際の Zed での確認は [#19] で別途追跡しています。

[#19]: https://github.com/tya5/shellboy-services/issues/19
[#32]: https://github.com/tya5/shellboy-services/issues/32
[#37]: https://github.com/tya5/shellboy-services/issues/37
[#38]: https://github.com/tya5/shellboy-services/issues/38
[Hosted baseline CI]: https://github.com/tya5/shellboy-services/actions/runs/46632990595
