# Shellboy Services v0.2.0

Release candidate. Changes since Services v0.1.0, based on Services main at
`1a03429aaaa7ec29696ea7fb6a988f2aa90a3f03`. Core versions below apply per
integration; upgrading the Services package does not upgrade Core.

## English

| Change | Core requirement | Scripted and real-world evidence |
| --- | --- | --- |
| `shellboy-team --help` and empty invocation now show route usage without configuration. | None for help. Use Core v0.20.0 or later for team workflows using named recipients. | CLI tests cover usage without configuration. No live team host is needed for help. |
| Slack Socket Mode bot mentions and Teams Bot Connector messages can become Thread asks. The connector saves confirmed admission before acknowledging, recovers redelivery by its original operation ID, and does not repeat an uncertain outbound post. See the [Slack](../recipes/slack-chat/README.md) and [Teams](../recipes/teams-chat/README.md) recipes. | Core v0.19.0 or later for the direct Thread routes in these recipes. | Loopback transport, fake Core, and receipt-store witnesses cover intake and recovery. No real Slack workspace or Teams tenant was tested. |
| Zed ACP v1 bridge ([#11], [#13], [#16], [#21]): prompts, streamed text and shell output, project-scoped Thread listing, bounded history loading, Turn-only ACP cancel, Close without interrupt, and resume without replay. Question forms ([#16], absent from the earlier baseline) answer human Thread asks. | **Core v0.20.0 exactly** (IPC 71); #21 pairs the bridge with this released version. | Hosted run [46550848032][Core 0.20 ACP CI] passed locked tests on all three OSes and the scripted ACP suite against checksum-verified Core v0.20.0 on Ubuntu. The suite covers question handling; it does not establish Zed UI behavior. The reported Zed 1.30.2 run confirmed only a greeting and reply; forms, streamed display, shell cards, Stop behavior, listing, load notices, and resume have not yet been observed in Zed ([#19]). |
| Thread plan in Zed's plan panel ([#24], [#25]): run `shellboy-editor ping` from the Thread shell to check editor attachment and `shellboy-editor plan` to publish the complete plan; subsequent calls replace it, and an empty list clears it. Plans are not stored in Core History or edited from Zed. | ACP plan delivery uses the paired bridge's **Core v0.20.0** requirement (IPC 71). | The separate [#25 replacement/clear witness at `0ae5c8c`][Core 0.19 plan witness] used Core v0.19.0; it is historical behavior evidence, not a v0.20.0 pair test. The hosted v0.20.0 run above does not invoke `shellboy-editor` and therefore does not cover plan publication. Real Zed plan-panel rendering remains unverified. |
| MCP stdio negotiation ([#9]) requests `2025-11-25`, validates the selected version, and accepts supported older revisions through `2024-11-05`. | None for standalone MCP commands; server/runtime prerequisites are separate. | Scripted negotiation includes the `2024-11-05` fallback. In [macOS real-server trials](../recipes/playwright-mcp/REAL-SERVER-TRIAL.md), Playwright `0.0.40` selected `2025-06-18`; Chrome DevTools `1.14.0` and Context7 `4.9.1` selected `2025-11-25`. Listing, schema, and sample calls worked in stdio. An external Streamable HTTP client also navigated and took a snapshot with Playwright; the HTTP schema check was not recorded. Linux and Windows were not tried in these trials. |
| [Office documents recipe](../recipes/office-documents/SKILL.md): local extraction, editing, and conversion using copies and separate outputs. | No Core version floor for the local tools. | Synthetic document smoke checks ran with real tools on macOS arm64, including spreadsheet recalculation and selected PDF exports. A Windows 11 work PC and real Office/OneDrive workflows were not verified. |
| Obsidian ([#6]): proposed official CLI and Markdown/Docs workflow, not shipped in this candidate. | No Services or Core runtime requirement for the standalone Obsidian CLI. The proposed Docs workflow is not validated here. | No scripted vault workflow passed. The official CLI was not available for the recorded local check; a test on a vault copy remains in [#19]. |
| [Team-admin decision guide](../recipes/team-admin/SKILL.md) and [Studio runbook](../recipes/team-admin/studio-provisioning.md) separate identity, membership, owner isolation, and contact policy. The current team trial checks trusted-proxy routing with disposable owners. | Core v0.20.0 or later for named-recipient team workflows. The trusted-proxy trial uses released Studio v0.7.1 with Core v0.20.0 (IPC 71). | The [released-pair trial] passed on Ubuntu using checksum-verified releases. Earlier fixtures used Core v0.19.0 (IPC 61) with Studio source `d876917` for trusted proxy and `f0a0a05` for OIDC. OIDC is tracked separately: the current pair does not test OIDC, a real IdP, or production deployment. |
| [Transactional directory](team-directory.md) ([#3]): Linux/macOS service with private SQLite, UID-bound Unix sockets, atomic member/policy publication, and saved receipt recovery. New managed asks fail closed without the directory; no live file fallback. Windows remains a sender, not a directory host. | Core v0.20.0 or later for the managed named-recipient relay. Directory administration itself does not call Core. | The [Services-only hosted trial] runs the opt-in receipt-recovery test with checksum-verified Core v0.20.0 (IPC 71). The directory job does not run Studio; the trusted-proxy job tests the released Studio/Core pair separately. Platform tests cover Windows refusal of live directory commands. A two-member EC2 host trial is pending [#19]. |
| SCIM and leaver handling ([#15]): the directory commits identity, effective permissions, and per-subject audit changes together. SCIM deactivation or deletion blocks the next new ask and Studio owner lookup without deleting member data; an admin deny takes precedence over SCIM activation. | SCIM administration and resolver lookup do not call Core. Named-recipient routing still needs Core v0.20.0 or later. | The [Services-only hosted trial] passed with Core v0.20.0 and disposable owners, covering receiver and direct resolver refusal after revocation. A real IdP was not tested. The Studio-front resolver integration is tracked in [Studio #232]; the two-member EC2 trial is tracked in [#19]. |
| Container exec transport ([#17]): an admin relay can use fixed `podman exec` or `docker exec` arguments to reach the configured containers instead of restricted SSH. It uses framed stdin, not a shell or PTY. | Core v0.20.0 or later for the sender's exact named-recipient lookup. Podman or Docker is a separate host prerequisite. | The [Services-only hosted trial] checked the exact named-recipient lookup with Core v0.20.0 and the fixed invocation with a fake runtime. Real Podman (including rootless mode) and Docker have not been tested. |

The table distinguishes baseline evidence from checks of the updated ACP bridge. The preceding candidate (`079e911`) separately
passed the [locked tests on all three OSes][candidate CI] and the [hosted directory,
SCIM, and fake-runtime exec rerun][candidate team trial]. These are scripted
checks, not real-machine acceptance.

## 日本語

これはリリース候補です。Services v0.1.0 以降、Services main の
`1a03429aaaa7ec29696ea7fb6a988f2aa90a3f03` までの変更をまとめています。
Core の要件は連携機能ごとに異なります。Services を更新しても Core は更新されません。

| 変更 | Core の要件 | スクリプト検証・実機確認 |
| --- | --- | --- |
| `shellboy-team --help` と引数なしの起動で、設定なしでも経路ごとの使い方を表示します。 | ヘルプ表示には不要です。名前付き受信先を使うチーム連携は Core v0.20.0 以上が必要です。 | 設定なしのヘルプ表示を CLI テストで確認しています。実チーム環境は不要です。 |
| Slack Socket Mode のボット宛てメンションと Teams Bot Connector のメッセージを Thread への依頼にできます。受理を保存してから応答し、再配信は元の操作 ID で復旧します。送信結果が不明な投稿は繰り返しません。[Slack](../recipes/slack-chat/README.md)・[Teams](../recipes/teams-chat/README.md) の手順を参照してください。 | 手順にある Thread への直接ルーティングは Core v0.19.0 以上。 | ループバックの通信、模擬 Core、受理記録ストアで受信と復旧を確認しています。実際の Slack ワークスペースや Teams テナントでは未確認です。 |
Zed 用 ACP v1 ブリッジ（[#11]、[#13]、[#16]、[#21]）。プロンプト、テキストとシェル出力の逐次表示、プロジェクト別 Thread 一覧、範囲を限定した履歴読み込み、Turn だけを中断する ACP cancel、中断しない Close、再送しない再開に対応します。質問フォーム（[#16]。以前のベースラインには未収録）で Thread の人間向け質問に回答できます。 | **Core v0.20.0 専用**（IPC 71）です。#21 でリリース済みのこのバージョンに組み合わせます。 | [ホスト試験 46550848032][Core 0.20 ACP CI]では、チェックサム確認済み Core v0.20.0 に対するスクリプトが Ubuntu で合格し、ロック済みテストは 3 OS で合格しました。スクリプトは質問処理を確認していますが、Zed の UI 動作を示すものではありません。Zed 1.30.2 の報告で確認できたのは挨拶と応答のみです。フォーム、逐次表示、シェルカード、Stop の動作、一覧、読み込み通知、再開は Zed で未確認です（[#19]）。 |
| Zed の計画パネルに Thread の計画を表示（[#24]、[#25]）。Thread のシェルから `shellboy-editor ping` でエディター接続を確認し、`shellboy-editor plan` で全計画を送信します。次回以降は全置換し、空のリストで消去します。Core History には保存せず、Zed から編集する機能もありません。 | ACP 計画配信は **Core v0.20.0** のブリッジ要件（IPC 71）に従います。 | [#25 の全置換・消去スクリプト検証（`0ae5c8c`）][Core 0.19 plan witness]は Core v0.19.0 を使用しました。これは過去の動作検証であり、v0.20.0 との組み合わせの検証ではありません。上記の v0.20.0 ホスト試験は `shellboy-editor` を起動しないため、計画配信を検証していません。Zed の計画パネル表示は実機で未確認です。 |
| MCP の stdio バージョン交渉（[#9]）。`2025-11-25` を提示し、サーバーが選んだ版を検証します。対応する旧版は `2024-11-05` までです。 | 単独の MCP コマンドには不要です。サーバーや実行環境の要件は別です。 | スクリプトで `2024-11-05` の選択を確認しました。[macOS 実サーバー試験](../recipes/playwright-mcp/REAL-SERVER-TRIAL.md)では Playwright `0.0.40` が `2025-06-18`、Chrome DevTools `1.14.0` と Context7 `4.9.1` が `2025-11-25` を選択し、stdio で一覧・スキーマ・サンプル呼び出しが動作しました。Playwright の外部 Streamable HTTP クライアントでもページ移動とスナップショットは成功しましたが、HTTP のスキーマ確認は記録されていません。Linux と Windows の実サーバー試験は未実施です。 |
| [Office 文書レシピ](../recipes/office-documents/SKILL.md)。原本のコピーと別の出力先を使い、ローカルで抽出・編集・変換します。 | ローカルツールに Core の最低バージョン要件はありません。 | macOS arm64 で実ツールと合成文書を使い、表計算の再計算や一部の PDF 変換を確認しました。Windows 11 の業務端末や実際の Office・OneDrive 運用は未確認です。 |
| Obsidian（[#6]）。公式 CLI と Markdown/Docs を使う手順は提案段階で、この候補に含みません。 | Obsidian CLI 単体に Services や Core は不要です。Docs 連携案はここでは未検証です。 | vault 操作を検証したスクリプトはありません。記録されたローカル環境では公式 CLI を利用できず、vault のコピーでの確認は [#19] に残っています。 |
| [チーム管理ガイド](../recipes/team-admin/SKILL.md)と [Studio 運用手順](../recipes/team-admin/studio-provisioning.md)。本人確認、所属、オーナーの分離、連絡ポリシーを個別に扱います。現在のチーム試験では、一時オーナーを使って信頼済みプロキシ経由のルーティングを確認します。 | 名前付き受信先のチーム連携は Core v0.20.0 以上。信頼済みプロキシの試験では、公開済みの Studio v0.7.1 と Core v0.20.0（IPC 71）を組み合わせます。 | [公開版の組み合わせによる試験][released-pair trial]は、両方のチェックサムを確認したうえで Ubuntu で合格しました。過去の試験では、Core v0.19.0（IPC 61）と Studio のソース `d876917`（信頼済みプロキシ）または `f0a0a05`（OIDC）を使用しました。OIDC は別途追跡しています。現在の組み合わせでは OIDC、実際の IdP、本番環境を検証していません。 |
| [トランザクション型ディレクトリ](team-directory.md)（[#3]）。Linux/macOS 上の非公開 SQLite と UID を照合する Unix ソケットを使い、メンバー情報とポリシーを一括確定し、保存した受理記録から復旧します。ディレクトリ停止時、新規の管理対象依頼は拒否し、ファイルには切り替えません。Windows は送信側として利用できますが、ディレクトリはホストできません。 | 管理対象の名前付き受信先へのリレーは Core v0.20.0 以上。ディレクトリ管理自体は Core を呼び出しません。 | [Services 単体のホスト試験][Services-only hosted trial]では、チェックサムを確認した Core v0.20.0（IPC 71）を使い、通常は実行しない受理記録の復旧テストを明示的に実行しました。ディレクトリのジョブでは Studio を起動しません。公開済みの Studio と Core の組み合わせは、信頼済みプロキシのジョブで別に検証します。Windows でライブ用コマンドを拒否することはプラットフォームテストで確認します。2 人での EC2 実機試験は [#19] に残っています。 |
| SCIM と離任時のアクセス停止（[#15]）。ディレクトリは利用者情報、有効な権限、対象者ごとの監査記録を一括で確定します。SCIM で無効化または削除すると、データを残したまま次の新規依頼と Studio オーナーの照会を拒否します。SCIM で有効でも管理者の拒否が優先されます。 | SCIM 管理とオーナー照会自体は Core を呼び出しません。名前付き受信先へのルーティングは引き続き Core v0.20.0 以上が必要です。 | [Services 単体のホスト試験][Services-only hosted trial]では Core v0.20.0 と一時オーナーを使い、権限取り消し後に受信側とリゾルバーへの直接照会が拒否されることを確認しました。実際の IdP では未検証です。Studio フロントからリゾルバーを経由する経路は [Studio #232]、2 人での EC2 実機試験は [#19] で追跡しています。 |
| コンテナの exec 転送（[#17]）。管理者リレーは制限付き SSH の代わりに、固定引数の `podman exec` または `docker exec` で設定済みコンテナに転送できます。フレーム化した標準入力を使い、シェルや PTY は使いません。 | 送信側で名前付き受信先を厳密に照合するには Core v0.20.0 以上が必要です。ホストには別途 Podman または Docker が必要です。 | [Services 単体のホスト試験][Services-only hosted trial]では Core v0.20.0 で名前付き受信先の照合を、模擬ランタイムで固定引数の呼び出しを確認しました。rootless モードを含む実際の Podman と Docker は未検証です。 |

表では、当初の検証記録と ACP ブリッジ更新後の検証を区別しています。直前のリリース候補（`079e911`）でも、
[3 OS のロック済み依存関係でのテスト][candidate CI]と、ホスト上での
[ディレクトリ・SCIM・模擬ランタイムによる exec の再検証][candidate team trial]が
合格しました。いずれもスクリプト検証であり、実機での受け入れ確認ではありません。

[#3]: https://github.com/tya5/shellboy-services/issues/3
[#6]: https://github.com/tya5/shellboy-services/issues/6
[#9]: https://github.com/tya5/shellboy-services/issues/9
[#11]: https://github.com/tya5/shellboy-services/issues/11
[#13]: https://github.com/tya5/shellboy-services/issues/13
[#15]: https://github.com/tya5/shellboy-services/issues/15
[#16]: https://github.com/tya5/shellboy-services/issues/16
[#17]: https://github.com/tya5/shellboy-services/issues/17
[#19]: https://github.com/tya5/shellboy-services/issues/19
[#21]: https://github.com/tya5/shellboy-services/issues/21
[#24]: https://github.com/tya5/shellboy-services/issues/24
[#25]: https://github.com/tya5/shellboy-services/issues/25
[Core 0.20 ACP CI]: https://github.com/tya5/shellboy-services/actions/runs/46550848032
[Core 0.19 plan witness]: https://github.com/tya5/shellboy-services/commit/0ae5c8c68100637ed3f1a2ee847d3331e56760c6
[Services-only hosted trial]: https://github.com/tya5/shellboy-services/actions/runs/46513694245
[Studio #232]: https://github.com/tya5/shellboy-studio/issues/232
[candidate CI]: https://github.com/tya5/shellboy-services/actions/runs/46526827697
[candidate team trial]: https://github.com/tya5/shellboy-services/actions/runs/46526827781

[released-pair trial]: https://github.com/tya5/shellboy-services/actions/runs/46569222776
