# Shellboy Services v0.13.0

## English

Changes since Services v0.12.0.

- **Pass an agent's usage-limit reset on to Core** ([#105](https://github.com/tya5/shellboy-services/issues/105)). When an agent ends a prompt with an error that says its plan or usage limit was reached, the ACP client now reports it to Core as a usage limit, with the reset time when the agent gave one, instead of the generic agent error. The decision uses only the error's code and data, never its message text. A limit error without a reset time is reported as a usage limit with no reset; an error that carries none of the agent's limit data, and any other failure, is reported as before. Core resumes a Turn whose reset is still ahead by itself, once, at that time, or at its next start if it was stopped then; with no reset, or one that has passed, a person retries. The client only reports the fact and does not wait for the reset. This needs Core v0.31.0.
- **Report background work only after Core accepted it** ([#105](https://github.com/tya5/shellboy-services/issues/105)). A report that the agent has background work pending was counted as delivered even when Core did not accept it, so a Run could wait on background work that Core never learned about. The client now counts a report as delivered only after Core answered it with success. After a failure the next idle moment offers the same change again, and every finish carries the current value. There is still no timer or polling loop.
- **Show the agent's own names for its models** ([#106](https://github.com/tya5/shellboy-services/issues/106)). The connection check reports each model with the name the agent gave it, the model the agent reports for an attempt carries its name, and a model or effort selection the agent refuses lists the options the agent's session offered. A name is exactly what the agent reported. A value that is blank, too long or holds a control character is not offered, a name that does not fit is left out, and a list is cut at 128 options.
- **Report the agent's context use** ([#107](https://github.com/tya5/shellboy-services/issues/107)). The client keeps the latest context use the agent reported for the running prompt (`used` and `size`) and sends it with the Turn's finish, on any outcome. A prompt that reported none sends none, one prompt's value never rides another's finish, and a replaced session never sends its predecessor's. Nothing is estimated. Core shows it as the Thread's `agent_context`.
- **A license summary and a package list in every archive** ([#109](https://github.com/tya5/shellboy-services/issues/109)). `THIRD-PARTY-NOTICES.html` now opens with a table of each license and how many packages use it; every license text stays in full below it. Beside it, `THIRD-PARTY-PACKAGES.csv` lists each package once with its version, license, copyright lines and the part it ships in, for registering Services with an organisation. Both come from the same scan and name the same packages; the release stops when they would not. Every binary archive and the recipes archive carries both.

This release speaks native IPC 136 and CLI contract 2, so it needs Core v0.31.0 exactly. It does not also speak the earlier forms: with Core v0.30.1 or older the connection fails because the native IPC version differs, and with a later Core that changes the native IPC version it fails the same way. Update Core and Services together.

### Core pairing and verification

Core CLI contract: 2. Minimum Core release: v0.31.0. Release pairing: Core v0.31.0 (native IPC 136). Update Core and Services together.

The release workflow generates `THIRD-PARTY-NOTICES.html` and `THIRD-PARTY-PACKAGES.csv` from the locked dependencies and includes both with `LICENSE` in every binary archive and the recipes archive. It checks both packaged files before writing `SHA256SUMS`. Verify the archives against `SHA256SUMS` before unpacking them.

## 日本語

Services v0.12.0 からの変更点です。

- **エージェントの利用上限の解除時刻を Core に渡します**（[#105](https://github.com/tya5/shellboy-services/issues/105)）。エージェントが、プランまたは利用上限に達したことを示すエラーでプロンプトを終えたとき、ACP クライアントは、汎用のエージェントエラーではなく、利用上限として Core に報告します。エージェントが解除時刻を示していれば、それも渡します。判定に使うのはエラーのコードとデータだけで、メッセージの文は読みません。解除時刻のない上限のエラーは、解除時刻なしの利用上限として報告します。エージェントの上限のデータをまったく持たないエラーと、そのほかの失敗は、従来どおりに報告します。解除時刻がまだ先にある場合、Core がその時刻に 1 回だけ自動でターンを再開します。その時刻に Core が止まっていたときは、次の起動で再開します。解除時刻がない場合や過ぎている場合は、人が再試行します。クライアントは事実を報告するだけで、解除を待ちません。Core v0.31.0 が必要です。
- **バックグラウンド作業の報告は、Core が受け付けた後にだけ届いたとみなします**（[#105](https://github.com/tya5/shellboy-services/issues/105)）。エージェントにバックグラウンド作業が残っているという報告は、Core が受け付けなかった場合でも届いたものとして数えられ、Core が知らないバックグラウンド作業を Run が待つことがありました。クライアントは、Core が成功で応答した後にだけ、届いたものとして数えます。失敗した後は、次のアイドルのときに同じ変更をもう一度送り、ターンの終了の報告は常に現在の値を運びます。タイマーやポーリングのループはありません。
- **エージェント自身のモデル名を表示します**（[#106](https://github.com/tya5/shellboy-services/issues/106)）。接続確認は、エージェントが付けた名前とともにモデルを報告します。試行で報告するモデルにも名前が付き、エージェントが拒否したモデルや強度の選択には、エージェントのセッションが示した選択肢が並びます。名前は、エージェントが報告したとおりのものです。空白だけ、長すぎる、制御文字を含む値は出さず、収まらない名前は省いて選択肢だけを残し、一覧は 128 件で切ります。
- **エージェントのコンテキスト量を報告します**（[#107](https://github.com/tya5/shellboy-services/issues/107)）。クライアントは、実行中のプロンプトについてエージェントが報告した最新のコンテキスト量（`used` と `size`）を保持し、結果にかかわらずターンの終了とともに送ります。報告のなかったプロンプトは何も送らず、あるプロンプトの値が別のプロンプトの終了に付くことも、置き換えられたセッションが前のセッションの値を送ることもありません。推定はしません。Core はこれをスレッドの `agent_context` として表示します。
- **すべてのアーカイブにライセンスの一覧表とパッケージの一覧を収録します**（[#109](https://github.com/tya5/shellboy-services/issues/109)）。`THIRD-PARTY-NOTICES.html` の冒頭に、ライセンスの種類ごとに使っているパッケージの数を示す表を置きました。ライセンスの本文は、その下にすべてそのまま残ります。あわせて `THIRD-PARTY-PACKAGES.csv` に、パッケージごとに 1 行で、版、ライセンス、著作権表示の行、収録先を記載します。組織に Services を登録するときに使えます。2 つのファイルは同じ走査から作られ、同じパッケージを挙げます。一致しない場合、リリースは止まります。すべてのバイナリアーカイブとレシピアーカイブに両方を収録します。

このリリースはネイティブ IPC 136 と CLI 契約 2 を使うため、Core v0.31.0 だけと組み合わせられます。以前の形は話しません。Core v0.30.1 以前では、ネイティブ IPC の版が違うため接続に失敗します。ネイティブ IPC の版を変えた後の Core でも同じです。Core と Services は一緒に更新してください。

### Core の組み合わせと検証

Core CLI 契約: 2。必要な Core の最小バージョンは v0.31.0 です。Core v0.31.0（ネイティブ IPC 136）と組み合わせます。Core と Services は一緒に更新してください。

リリース時には、ロックファイルで固定した依存関係から `THIRD-PARTY-NOTICES.html` と `THIRD-PARTY-PACKAGES.csv` を生成し、すべてのバイナリアーカイブとレシピアーカイブに `LICENSE` とともに収録します。アーカイブ内の両ファイルを確認してから `SHA256SUMS` を作成します。展開前にアーカイブを `SHA256SUMS` で照合してください。

**Full Changelog**: https://github.com/tya5/shellboy-services/compare/v0.12.0...v0.13.0
