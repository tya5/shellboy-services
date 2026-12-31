# Shellboy Services v0.16.0

## English

Changes since Services v0.15.0.

- **Update Core and Services together** ([#123](https://github.com/tya5/shellboy-services/issues/123)). The ACP client requires Core v0.34.0, which speaks native IPC 148. Earlier Core releases do not support this protocol version.
- **Hear when a conversation needs you, on a Mac** ([#122](https://github.com/tya5/shellboy-services/issues/122)). The new [spoken notices recipe](https://github.com/tya5/shellboy-services/blob/v0.16.0/recipes/spoken-notices/SKILL.md) sets up a small service that says one short sentence, such as "There is a question from Booking review." It speaks when a question is waiting for you, when a Thread reports work you asked to be told about, and when work has failed or is waiting for recovery. It does not read the question itself aloud, and you can have it leave out names.
  - **When it speaks.** Only while the Mac is unlocked and was used recently (within five minutes, unless you change it), and outside any quiet hours you set. Whatever is still open when you come back is counted in one sentence. If the service stops at the wrong moment, a notice can be lost; it is not repeated.
  - **Setting it up.** You need macOS, Python 3.10 or later and Services [registered as a Docs source](https://github.com/tya5/shellboy-services/blob/v0.16.0/docs/install.md#register-services-docs-and-recipes). Then tell a conversation "Tell me aloud when you need my attention". The recipe has it ask about voice, names and quiet hours, and get your approval before it sets anything up.
  - **Voices.** The default is `/usr/bin/say`, which comes with macOS. The recipe also links to [VOICEVOX](https://voicevox.hiroshiba.jp/) and [AivisSpeech](https://aivis-project.com/), but has no setup steps for them and does not cover their terms. Check those on their sites before you use them.
  - **What has been tried.** Recipe tests on macOS with test data, and one trial in which a conversation found the recipe and, after one approval, set the service up with only questions turned on. In the tests, notices were written to a file instead of spoken; the trial did not get as far as a notice, and none has been heard end to end yet. The recipe does not support Windows or Linux.

### Core pairing and verification

Core CLI contract: 2. Minimum Core release: v0.34.0. Release pairing: Core v0.34.0 (native IPC 148).

## 日本語

Services v0.15.0 からの変更点です。

- **Core と Services を一緒に更新してください**（[#123](https://github.com/tya5/shellboy-services/issues/123)）。ACP クライアントにはネイティブ IPC 148 に対応する Core v0.34.0 が必要です。それより前の Core はこのプロトコルの版に対応していません。
- **確認が必要になったら、Mac が声で知らせます**（[#122](https://github.com/tya5/shellboy-services/issues/122)）。新しい[音声通知のレシピ](https://github.com/tya5/shellboy-services/blob/v0.16.0/recipes/spoken-notices/SKILL.md)で、「お知らせです。予約の確認画面から質問が1件あります。」のように短く話す小さなサービスを用意できます。声で知らせるのは、あなたへの質問が届いたとき、終わったら知らせるよう頼んだ作業の報告があったとき、作業が失敗したか復旧を待っているときです。質問の本文は読み上げません。名前を言わない設定にもできます。
  - **話すタイミング**: Mac のロックが解除されていて、直前まで使われていたときだけ話します（初期設定では5分以内）。静かにしてほしい時間帯も決められます。席を外している間に届いて残っているものは、戻ったときに件数をまとめて知らせます。サービスが途中で止まると通知が失われることがあり、その通知は繰り返しません。
  - **使い始めるには**: macOS と Python 3.10 以降が必要です。Services を [Docs の参照先として登録](https://github.com/tya5/shellboy-services/blob/v0.16.0/docs/install.md#register-services-docs-and-recipes)し、会話で「確認が要るときに声で教えて」と頼んでください。レシピでは、声や名前の扱い、静かにする時間帯を尋ね、承認を得てから設定する手順になっています。
  - **声**: 初期設定では macOS に付属する `/usr/bin/say` を使います。レシピには [VOICEVOX](https://voicevox.hiroshiba.jp/) と [AivisSpeech](https://aivis-project.com/) へのリンクもありますが、設定手順や利用条件は書かれていません。使う前に、それぞれのサイトで利用条件を確認してください。
  - **試した範囲**: macOS で、テスト用のデータを使ってレシピのテストをしました。また、会話がレシピを見つけ、1回の承認で設定まで終えた例が1つあります（オンにしたのは質問の通知だけです）。テストでは通知を声に出さずファイルへ書き出しました。設定まで終えた例では、通知が届くところまでは確かめていません。実際の通知を耳で聞いた確認も、まだできていません。Windows と Linux には対応していません。

### Core の組み合わせと検証

Core CLI 契約: 2。必要な Core の最小バージョンは v0.34.0 です。Core v0.34.0（ネイティブ IPC 148）と組み合わせます。

**Full Changelog**: https://github.com/tya5/shellboy-services/compare/v0.15.0...v0.16.0
