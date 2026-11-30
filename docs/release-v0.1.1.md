# Shellboy Services v0.1.1

[日本語](#日本語)

## English

Changes since [v0.1.0](https://github.com/tya5/shellboy-services/releases/tag/v0.1.0).

- **Get `shellboy-team` usage without a route config ([#1](https://github.com/tya5/shellboy-services/issues/1)).** Run `shellboy-team --help`, `shellboy-team -h`, or `shellboy-team` with no arguments. Usage lists the `report`, `receive-health`, `bridge`, and `receive-ask` modes, the JSON configuration each expects, and the request and answer byte limits. A mode invoked without its required config still reports an error. Existing route configs need no changes.
- **Set up a Studio backend for each team member.** The updated [team-admin recipe](../recipes/team-admin/SKILL.md) describes running each backend under its member's OS account, with separate Core data and Studio configuration. The Studio front runs as a separate service account and reaches personal backends over permission-restricted Unix sockets in the same OS and filesystem namespace. SSH-only hosts can still use the restricted relay; that does not create a Studio route.
- **Configure one identity mode at the Studio front.** For trusted-proxy mode, the recipe shows how the front verifies the gateway's peer UID and how the gateway replaces incoming identity headers with a verified identity. For OIDC, it documents authorization code with S256 PKCE and routing by exact issuer and subject. The OIDC trial uses a pinned Studio development build. This release ships the Services binaries and recipe, not Studio or Core; the Studio front config is separate from `shellboy-team` route configs.

### Verification

The [hosted Ubuntu team trial](https://github.com/tya5/shellboy-services/actions/runs/46339393114) passed at Services commit `049cfa0`. It used released Core v0.19.0, separate pinned Studio builds, and disposable local accounts and data.

- **Trusted proxy:** The trial checked per-user routes, socket permissions, unknown identities, and an offline backend that did not affect the other route. It also exercised health reports and restricted localhost SSH delivery.
- **OIDC:** A loopback HTTPS issuer with a dedicated fixture CA checked the authorization-code exchange and S256 PKCE. The trial checked per-user routes and rejection of an unmapped subject. Signing one user out closed that user's active WebSocket without signing the other user out.

This trial did not verify a production gateway or identity provider, a deployed browser-facing front, or installation or upgrade on a real shared server.

## 日本語

[v0.1.0](https://github.com/tya5/shellboy-services/releases/tag/v0.1.0) からの変更です。

- **経路設定なしで `shellboy-team` の使い方を表示します（[#1](https://github.com/tya5/shellboy-services/issues/1)）。** `shellboy-team --help`、`shellboy-team -h`、または引数なしの `shellboy-team` で、`report`、`receive-health`、`bridge`、`receive-ask` の各モード、必要な JSON 設定、依頼と回答のバイト数の上限を確認できます。モードを指定して必須の設定を省くと、従来どおりエラーになります。既存の経路設定を変更する必要はありません。
- **利用者ごとに Studio バックエンドを用意します。** 更新した [team-admin レシピ](../recipes/team-admin/SKILL.md) では、利用者本人の OS アカウントで、個別の Core データと Studio 設定を使ってバックエンドを動かす手順を説明します。Studio フロントは別のサービスアカウントで動作し、同じ OS とファイルシステムの名前空間内にある、アクセス権を制限した Unix ソケットで各バックエンドに接続します。SSH でしか接続できないホストでも制限付きの中継は使えますが、Studio の接続経路にはなりません。
- **Studio フロントでは利用者を識別する方式を一つ選びます。** 信頼プロキシ方式では、フロントがゲートウェイの接続元 UID を検証し、ゲートウェイが受信した識別ヘッダーを検証済みの値に置き換える構成を説明します。OIDC 方式では、認可コードと S256 PKCE を使い、発行者と subject の完全一致で経路を選びます。OIDC の試験にはリビジョンを固定した Studio の開発版を使用しました。このリリースに含まれるのは Services のバイナリとレシピで、Studio と Core は含まれません。Studio フロントの設定は `shellboy-team` の経路設定とは別です。

### 検証結果

Services のコミット `049cfa0` で [Ubuntu CI のチーム試験](https://github.com/tya5/shellboy-services/actions/runs/46339393114) が成功しました。公開済みの Core v0.19.0 と、方式ごとにリビジョンを固定した Studio を、試験用のローカルアカウントとデータで動かしました。

- **信頼プロキシ:** 利用者ごとの経路、ソケットの権限、未割り当ての利用者の扱い、一方のバックエンドが停止しても他方の経路に影響しないことを確認しました。稼働状況のレポートと、ローカルホストへの制限付き SSH 配信も確認しました。
- **OIDC:** 試験専用 CA で署名したループバックの HTTPS 発行者を使い、認可コードの交換と S256 PKCE を確認しました。利用者ごとの経路と、未割り当ての subject に経路を割り当てないことを確認しました。一方の利用者がサインアウトすると、その利用者の WebSocket は閉じ、他方はサインインしたままでした。

本番のゲートウェイや ID プロバイダー、ブラウザー向けにデプロイしたフロント、実際の共有サーバーへの導入や更新は、この試験では検証していません。
