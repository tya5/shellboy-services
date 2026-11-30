# Shellboy Services v0.1.1 (draft)

[日本語](#日本語)

## English

Changes since [v0.1.0](https://github.com/tya5/shellboy-services/releases/tag/v0.1.0). This is a draft, not a published release.

- **Find the route commands without a config file.** `shellboy-team --help`, `-h`, or no arguments prints the report and bridge modes, the required paths, and the request and answer size limits. None of these invocations starts a route or contacts an owner.
- **Give each person a separate Studio backend.** The updated [team-admin recipe](../recipes/team-admin/SKILL.md) explains how to run each backend under that person's OS account, with its own Core data and Studio config. The team front routes to those backends through Unix sockets in the same OS and filesystem namespace. An SSH-only host does not become a Studio backend.
- **Choose one way to identify users at the Studio front.** In trusted-proxy mode, the front checks the HTTPS gateway's peer UID, and the gateway replaces caller-supplied identity headers with the verified identity. In OIDC mode, a compatible Studio build handles sign-in with authorization code and S256 PKCE, and the admin maps the exact issuer and subject to a backend. The OIDC recipe and trial target a pinned Studio development build; this Services release does not ship either Studio mode. The [recipe](../recipes/team-admin/SKILL.md) lists the requirements for each mode.

**Upgrading:** The CLI help change needs no route-config edits. Keep existing Core data and `shellboy-team` route configurations in place. To add Studio team access, follow the recipe using compatible Studio and Core builds and separate per-person backends. The Studio front config is separate from the Services relay config.

### Verification

The [hosted Ubuntu team trial](https://github.com/tya5/shellboy-services/actions/runs/46339393114) passed on 2026-11-30 UTC. It built separate pinned Studio versions and used disposable local accounts, Core data, and Unix sockets:

- **Trusted proxy:** A fixture gateway account routed Alice and Bob to their own backends. An unknown identity got **Not ready**; Bob's offline backend returned **Unreachable** without affecting Alice. The trial also checked backend socket permissions and restricted localhost SSH delivery and health reports.
- **OIDC:** A loopback HTTPS issuer checked the code exchange and S256 PKCE. Alice and Bob reached their own backends; an unmapped subject got **Not ready**. Signing Alice out closed her active WebSocket without signing Bob out.

**Not verified:** A real HTTPS gateway or identity provider, sign-in through a deployed browser-facing front, or installation or upgrade on a real shared server. The trial is not evidence of production deployment.

## 日本語

[v0.1.0](https://github.com/tya5/shellboy-services/releases/tag/v0.1.0) からの変更です。この文書は草案で、リリースはまだ公開されていません。

- **設定ファイルなしでコマンドを確認できます。** `shellboy-team --help`、`-h`、または引数なしで、レポートとブリッジのモード、必須のパス、依頼と回答のサイズ制限を表示します。経路を起動したり、オーナーに接続したりはしません。
- **利用者ごとに Studio のバックエンドを分けられます。** 更新した [team-admin レシピ](../recipes/team-admin/SKILL.md) は、各利用者の OS アカウントで、専用の Core データと Studio 設定を使ってバックエンドを動かす手順を説明します。チームフロントは同じ OS とファイルシステムの名前空間にある Unix ソケットを通じて接続します。SSH でしか接続できないホストは Studio の経路にはなりません。
- **Studio フロントで利用者を識別する方式を一つ選びます。** 信頼プロキシ方式では、フロントが HTTPS ゲートウェイの接続元 UID を確認し、ゲートウェイが利用者から渡された識別ヘッダーを検証済みの値に置き換えます。OIDC 方式では、対応する Studio が認可コードと S256 PKCE でサインインを行い、管理者が発行者と subject の組み合わせをバックエンドに割り当てます。OIDC の手順と試験の対象は、リビジョンを固定した Studio の開発版です。この Services リリースに Studio 本体は含まれません。各方式の要件は[レシピ](../recipes/team-admin/SKILL.md)を参照してください。

**更新時:** ヘルプの追加に伴う経路設定の変更は不要です。既存の Core データと `shellboy-team` の経路設定はそのまま使えます。Studio のチーム利用を追加する場合は、対応する Studio と Core を用意し、レシピに沿って利用者ごとにバックエンドを分けてください。Studio フロントの設定は Services の中継設定とは別です。

### 検証結果

2026-11-30（UTC）の [Ubuntu CI チーム試験](https://github.com/tya5/shellboy-services/actions/runs/46339393114) は成功しました。方式ごとに固定した Studio をビルドし、使い捨てのローカルアカウント、Core データ、Unix ソケットで確認しました。

- **信頼プロキシ:** 試験用ゲートウェイのアカウントを使い、Alice と Bob がそれぞれ自分のバックエンドに接続することを確認しました。未割り当ての利用者には準備未完了、Bob のバックエンドを停止すると到達不能を表示し、Alice の接続には影響しませんでした。バックエンドのソケット権限と、ローカルの制限付き SSH による依頼の配信と稼働状況の報告も確認しました。
- **OIDC:** ループバックの HTTPS 発行者で認可コードの交換と S256 PKCE を確認しました。Alice と Bob はそれぞれ自分のバックエンドに接続し、未割り当ての subject には準備未完了を表示しました。Alice がサインアウトすると、接続中の WebSocket が閉じ、Bob はサインインしたままでした。

**未検証:** 実際の HTTPS ゲートウェイや ID プロバイダー、デプロイしたフロントへのブラウザーからのサインイン、実際の共有サーバーへの導入・更新。本番環境での動作を確認したものではありません。
