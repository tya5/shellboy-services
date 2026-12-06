# Shellboy Services v0.7.0

## English

Changes since Services v0.6.0.

Core CLI contract: 1. Minimum Core release: v0.25.0. Release pairing: Core v0.25.0 (tag commit `f97f064a3dc1417df0604fc059f4ed1a32d2082b`, native IPC 100).

- **Find every shipped command and recipe in one place** ([#66](https://github.com/tya5/shellboy-services/issues/66)). The [README catalogue](https://github.com/tya5/shellboy-services/blob/1af890d29be48408efc3e94f322b54a093b91000/README.md#whats-in-this-repository) lists what each item does, links to its guide and tells you whether to download the platform binary archive or the recipes archive. Recipes are instructions, not installers. The terminal-agent guide remains bundled with Core.
- **Identify a Services executable before configuring it** ([#67](https://github.com/tya5/shellboy-services/issues/67)). All nine shipped binaries now report their own executable name and the Services build version with `--version`. Their `--help` links to the relevant guide and the Services repository. Neither flag needs a running owner or a configured service. An automated check covers all nine commands and verifies that their linked guide files exist.
- **Find Services guides from a Thread** ([#67](https://github.com/tya5/shellboy-services/issues/67)). The [install guide](https://github.com/tya5/shellboy-services/blob/1af890d29be48408efc3e94f322b54a093b91000/docs/install.md), ACP setup guide and recipes point to registering the extracted recipe archive root or a local checkout as a Docs source named `shellboy-services`. After explicit registration on the intended owner, Threads on that owner can find ACP, MCP and CGI guides with `shellboy docs search --source shellboy-services --query shellboy-acp` (or substitute another command). This needs no running Services binary, and Core does not bundle or automatically register Services.

### Upgrade and verification

Use the release's confirmed Core pairing for ACP and start the matching owner before connecting. Check the binary and recipe archives against `SHA256SUMS` before extracting. Standalone MCP commands do not require the ACP pairing.

Release qualification is pending: verify the exact locked builds on Linux, macOS and Windows, the CLI contract against the paired executable, and the required archive checksums and producer notices. The discovery test checks local command output and guide files, not installed binaries or live Docs registration. No installed-device or editor behavior is claimed here.

## 日本語

Services v0.6.0 以降の変更です。必要な Core CLI 契約は 1 です。最小 Core リリースは v0.25.0 です。リリースの組み合わせは Core v0.25.0（タグのコミット `f97f064a3dc1417df0604fc059f4ed1a32d2082b`、ネイティブ IPC 100）に固定します。

- **同梱のコマンドとレシピを一覧で確認**（[#66](https://github.com/tya5/shellboy-services/issues/66)）。[README の一覧](https://github.com/tya5/shellboy-services/blob/1af890d29be48408efc3e94f322b54a093b91000/README.md#whats-in-this-repository)から、各項目の用途、ガイド、入手先（プラットフォーム別のバイナリアーカイブまたはレシピアーカイブ）を確認できます。レシピは手順書であり、インストーラーではありません。ターミナルエージェントのガイドは引き続き Core に同梱されます。
- **設定前に Services の実行ファイルを確認**（[#67](https://github.com/tya5/shellboy-services/issues/67)）。同梱する 9 つの実行ファイルすべてで、`--version` に実行ファイル名と Services のビルドバージョンを表示します。`--help` には対応するガイドと Services リポジトリへのリンクを表示します。どちらもオーナーの起動やサービスの設定は不要です。自動テストは 9 つすべてのコマンドを対象とし、リンク先のガイドファイルが存在することも確認します。
- **Thread から Services のガイドを検索**（[#67](https://github.com/tya5/shellboy-services/issues/67)）。[インストールガイド](https://github.com/tya5/shellboy-services/blob/1af890d29be48408efc3e94f322b54a093b91000/docs/install.md)、ACP の設定ガイド、各レシピに、展開したレシピアーカイブのルートまたはローカルのチェックアウトを `shellboy-services` という名前で Docs ソースに登録する手順への案内を追加しました。対象のオーナーに明示的に登録すると、そのオーナーの Thread から `shellboy docs search --source shellboy-services --query shellboy-acp` などで ACP、MCP、CGI のガイドを検索できます。Services の実行ファイルを起動する必要はなく、Core が Services を同梱したり自動登録したりすることもありません。

### アップグレードと検証

ACP にはリリースで確認済みの Core の組み合わせを使用し、接続前に対応するオーナーを起動してください。バイナリとレシピのアーカイブは展開前に `SHA256SUMS` で照合してください。単独の MCP コマンドにはこの ACP の組み合わせは不要です。

リリース検証は未完了です。Linux、macOS、Windows でロックファイルに従ったビルドを確認し、組み合わせる実行ファイルが CLI 契約に対応していること、アーカイブのチェックサムと配布元の通知文書が揃っていることを確認します。自動テストの対象はローカルのコマンド出力とガイドファイルです。インストール済みの実行ファイル、実際の Docs 登録、実機やエディターでの動作を確認したものではありません。

**Full Changelog**: https://github.com/tya5/shellboy-services/compare/v0.6.0...v0.7.0
