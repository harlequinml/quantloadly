<div align="center">
  <img src="../../macos/Quantloadly/Resources/Assets.xcassets/AppIcon.appiconset/icon_128x128@2x.png" width="104" height="104" alt="Quantloadly">

  <h1>Quantloadly</h1>
  <p><strong>Mac から iOS アプリに署名し、インストールと署名の更新を行えます。</strong></p>

  <p>
    <a href="https://github.com/harlequinml/quantloadly/releases">ダウンロード</a> ·
    <a href="#クイックスタート">クイックスタート</a> ·
    <a href="../README.md">ドキュメント</a>
  </p>
</div>

[English](../../README.md) · [中文](README.zh-CN.md) · [繁體](README.zh-TW.md) · **日本語** · [한국어](README.ko.md) · [Deutsch](README.de.md) · [Français](README.fr.md) · [Polski](README.pl.md) · [Português](README.pt-BR.md) · [Українська](README.uk.md) · [Русский](README.ru.md)

Quantloadly は、**macOS 14 以降を搭載した Apple シリコンの Mac** 向けのオープンソースのサイドロードツールです。ネイティブの SwiftUI アプリが、ローカルで動作する Rust 製デーモン `quantloadlyd` を使って IPA ファイルを処理し、iPhone や iPad と通信します。

## ダウンロード

**バージョン `1.2.7`.** [GitHub Releases](https://github.com/harlequinml/quantloadly/releases) · arm64 DMG · PKG · SHA-256. アプリは ad-hoc 署名済みです。DMG と PKG は未署名で、Apple の公証を受けていません。

## クイックスタート

1. `Quantloadly.app` を開きます。ロックを解除した iPhone または iPad を USB で接続し、端末に確認が表示されたら **「信頼」** をタップします。
2. **Sideload** を開き、`.ipa` ファイルとインストール先の端末を選択します。
3. Apple ID でサインインします。確認を求められたら、信頼できるデバイスまたは SMS で 2 ファクタ認証を完了します。新規インストールでは Remote Anisette がデフォルトで有効になり、設定で無効にできます。代わりに `.p12` 証明書と対応する `.mobileprovision` プロファイルも使えます。
4. インストールを開始します。Wi-Fi を使う場合は、USB でペアリングした後に Finder で端末の Wi-Fi 接続を有効にします。

更新するには、元の Bundle ID が同じ IPA を選び、前回と同じデバイスとチームを指定します。署名後の Bundle ID を確認してください。新しい機能拡張には追加の App ID が必要になる場合があります。 [v1.2.7](../release-notes/v1.2.7.md)

## 主な機能

| 操作 | 機能 |
| --- | --- |
| **IPA の準備** | アーキテクチャ、FairPlay 暗号化、機能拡張、App ID を確認できます。バンドルのメタデータを編集し、未対応の機能拡張を取り除き、ユーザーが用意した tweak を組み込めます。 |
| **署名と書き出し** | 内包する機能拡張、フレームワーク、ライブラリから順に、最後にメインアプリへ署名します。Apple ID または P12 で署名してインストールするほか、署名の有無を選んで IPA を書き出せます。 |
| **インストールと更新** | USB または Wi-Fi 経由で iPhone や iPad にインストールできます。任意で有効にできるログイン項目のヘルパーは、GUI を閉じた後も対象アプリの署名を自動更新するスケジュールを管理します。 |
| **Mac 上での操作** | **Local Mac (試験機能)** で互換性のある iOS アプリを Apple シリコン向けにラップできます。端末のペアリング記録の書き出しや CLI からの IPA の確認も可能です。 |

## 以前のバージョンでの検証

メンテナーは SIP と Gatekeeper が有効なクリーンな Mac で、Apple ID の両方の 2FA 方式、USB インストール、再起動後に GUI を閉じた状態での Wi-Fi 更新とデータ保持、および実際の Apple プロファイルを使った拡張機能付きアプリの署名を確認しました。 [Status](../STATUS.md) · [Manual tests](../manual-tests.md).

## ドキュメント

インターフェイス全体がロシア語にも対応しています。

- [ユーザーガイド](../usage.md)で署名モード、CLI、トラブルシューティングを確認できます
- [コントリビューションガイド](../../CONTRIBUTING.md)にソースビルド、開発ツール、ローカルチェックをまとめています
- [変更履歴](../../CHANGELOG.md)でリリースの履歴と `main` の変更を確認できます
- [ドキュメント一覧](../README.md)にアーキテクチャ、IPC、リリース手順へのリンクがあります

## セキュリティとライセンス

正規に入手し、署名する権限のある IPA を使用してください。Quantloadly は FairPlay 暗号化を検出し、そのまま保持します。認証情報、秘密鍵、プロビジョニングプロファイル、ペアリング記録、署名成果物は公開しないでください。脆弱性の報告は[セキュリティポリシー](../../SECURITY.md)に従ってください。

Quantloadly は [GPL-3.0-only](../../LICENSE) で公開されています。依存ライブラリのライセンスについては[サードパーティ通知](../../THIRD_PARTY_LICENSES.md)を参照してください。
