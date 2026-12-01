# Shellboy Services v0.3.0

Release candidate. These notes cover the release highlights since Services
v0.2.0, based on Services main at `a041a0bcbca59e09d0b6d574023cb6eede39e1bd`.
The ACP bridge is paired with **Core v0.20.0 exactly (IPC 71)**. Updating
Services does not update Core.

## English

| Change | Core requirement | Scripted and real-world evidence |
| --- | --- | --- |
| The opt-in [editor recipe](../recipes/editor/SKILL.md) ([#29]) explains how to check attachment and use `shellboy-editor plan`, `read`, and `write` from the Thread shell. | The paired ACP bridge uses Core v0.20.0. | The recipe is on the source baseline. Following it in a real Zed session has not been verified. |
| On macOS and Linux, an ACP session can make its stdio MCP offers available to its Thread through `shellboy-mcp` ([#30]). Offers stay in session memory; the user's MCP configuration is not rewritten. | Core v0.20.0 for the paired bridge. | The hosted baseline's Ubuntu scripted ACP suite exercises the inherited Thread-shell route. This does not establish real Zed behavior. |
| `shellboy-mcp` can use Streamable HTTP via POST from local configuration or an eligible ACP session offer ([#33]). This is not legacy HTTP+SSE and does not include OAuth. | No Core requirement for the standalone configured command; ACP offers use the paired bridge. | The hosted baseline covers configured and session-offered HTTP against loopback fixtures. No live IdP or real Zed test was run for this change. |
| Windows supports `shellboy-editor ping`, `plan`, `read`, and `write` via a local named pipe for the current user ([#34]). This does not enable Windows ACP MCP offers. | Core v0.20.0 for the paired bridge. | The hosted baseline's native Windows scripted ACP suite runs the four commands from a tagged Core Thread shell. It does not cover a second Windows account or real Zed. |
| Zed's ACP model selector can show the models available for the Thread's Core connection and save a selection for the next prompt ([#35]). An unavailable catalogue does not block the session. | Core v0.20.0 for the paired bridge. | The hosted baseline covers selector behavior in the scripted ACP suite, not in a real Zed window. |

The [2026-12-01 hosted source-baseline run][baseline CI] passed on Ubuntu,
macOS, and Windows, including the released-Core scripted ACP and Windows
editor checks noted above. That run predates the version bump; it does not
qualify the versioned candidate, installed binaries, or a Studio desktop
bundle. Real Zed qualification remains separate ([#19]). The change in [#32]
is not included; it waits for Core v0.21.0.

## 日本語

これはリリース候補です。Services v0.2.0 以降の主な変更を、Services main の
`a041a0bcbca59e09d0b6d574023cb6eede39e1bd` を基準にまとめています。
ACP ブリッジは **Core v0.20.0（IPC 71）専用**です。Services を更新しても Core は更新されません。

| 変更 | Core の要件 | スクリプト検証・実機確認 |
| --- | --- | --- |
| 任意で使う[エディターレシピ](../recipes/editor/SKILL.md)（[#29]）で、接続の確認方法と、Thread のシェルから `shellboy-editor plan`、`read`、`write` を使う方法を説明します。 | ACP ブリッジは Core v0.20.0 と組み合わせます。 | レシピは基準となるソースに含まれます。実際の Zed セッションでこの手順を試す検証は行っていません。 |
| macOS と Linux では、ACP セッションが提示した stdio MCP サーバーを、その Thread から `shellboy-mcp` で利用できます（[#30]）。提示内容はセッションのメモリー内に保持し、利用者の MCP 設定は書き換えません。 | ACP ブリッジは Core v0.20.0 と組み合わせます。 | 基準ソースの Ubuntu ホスト試験では、Thread のシェルに引き継がれた経路を ACP スクリプトで確認しました。実際の Zed での動作を確認したものではありません。 |
| `shellboy-mcp` は、ローカル設定または対応する ACP セッションで指定された Streamable HTTP サーバーを POST で利用できます（[#33]）。従来の HTTP+SSE と OAuth には対応しません。 | ローカル設定を使う単独コマンドには不要です。ACP 経由では上記の組み合わせが必要です。 | 基準ソースのホスト試験では、ローカル設定とセッションの両方から、ループバックの模擬 HTTP サーバーを使って確認しました。この変更は実際の IdP や Zed では未検証です。 |
| Windows では、現在のユーザー専用のローカル名前付きパイプ経由で `shellboy-editor ping`、`plan`、`read`、`write` を使えます（[#34]）。Windows の ACP 経由で MCP サーバーが使えるようになるわけではありません。 | ACP ブリッジは Core v0.20.0 と組み合わせます。 | Windows のホスト試験では、タグ付き Core の Thread シェルから 4 コマンドを実行しました。別の Windows アカウントや実際の Zed では未検証です。 |
| Zed の ACP モデル選択欄に Thread の Core 接続で利用可能なモデルを表示し、次のプロンプトで使う選択を保存できます（[#35]）。モデル一覧を取得できなくてもセッションは利用できます。 | ACP ブリッジは Core v0.20.0 と組み合わせます。 | 基準ソースのホスト試験では ACP スクリプトでモデル選択を確認しました。実際の Zed の画面では未検証です。 |

[2026-12-01 の基準ソースのホスト試験][baseline CI]は Ubuntu、macOS、Windows で合格し、上記の
公開済み Core を使った ACP スクリプトと Windows エディターの確認を含みます。この試験はバージョン更新前のもので、
更新後の候補、インストール済みバイナリー、Studio デスクトップへの同梱は検証していません。
実際の Zed での確認は [#19] で別途追跡しています。[#32] は Core v0.21.0 を待つため、今回は含めません。

[#19]: https://github.com/tya5/shellboy-services/issues/19
[#29]: https://github.com/tya5/shellboy-services/issues/29
[#30]: https://github.com/tya5/shellboy-services/issues/30
[#32]: https://github.com/tya5/shellboy-services/issues/32
[#33]: https://github.com/tya5/shellboy-services/issues/33
[#34]: https://github.com/tya5/shellboy-services/issues/34
[#35]: https://github.com/tya5/shellboy-services/issues/35
[baseline CI]: https://github.com/tya5/shellboy-services/actions/runs/46614183357
