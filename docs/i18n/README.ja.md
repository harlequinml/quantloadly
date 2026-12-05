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

**バージョン `0.1.4` は開発者向けプレビューです。** [GitHub リリース](https://github.com/harlequinml/quantloadly/releases/tag/v0.1.4)にはソースアーカイブ、arm64 用の DMG と PKG が含まれます。アプリはアドホック署名で、インストーラは Apple の公証を受けていないため、macOS によってブロックされる場合があります。公開されている SHA-256 を確認するか、[ソースからビルド](../../CONTRIBUTING.md#build-and-test)してください。

## クイックスタート

1. `Quantloadly.app` を開きます。ロックを解除した iPhone または iPad を USB で接続し、端末に確認が表示されたら **「信頼」** をタップします。
2. **Sideload** を開き、`.ipa` ファイルとインストール先の端末を選択します。
3. Apple ID でサインインします。確認を求められたら、信頼できるデバイスまたは SMS で 2 ファクタ認証を完了します。Apple ID でのサインインには Remote Anisette プロバイダの利用への明示的な同意が必要です。代わりに `.p12` 証明書と対応する `.mobileprovision` プロファイルも使えます。
4. インストールを開始します。Wi-Fi を使う場合は、USB でペアリングした後に Finder で端末の Wi-Fi 接続を有効にします。

## 主な機能

| 操作 | 機能 |
| --- | --- |
| **IPA の準備** | アーキテクチャ、FairPlay 暗号化、機能拡張、App ID を確認できます。バンドルのメタデータを編集し、未対応の機能拡張を取り除き、ユーザーが用意した tweak を組み込めます。 |
| **署名と書き出し** | 内包する機能拡張、フレームワーク、ライブラリから順に、最後にメインアプリへ署名します。Apple ID または P12 で署名してインストールするほか、署名の有無を選んで IPA を書き出せます。 |
| **インストールと更新** | USB または Wi-Fi 経由で iPhone や iPad にインストールできます。任意で有効にできるログイン項目のヘルパーは、GUI を閉じた後も対象アプリの署名を自動更新するスケジュールを管理します。 |
| **Mac 上での操作** | **Local Mac** で互換性のある iOS アプリを Apple シリコン向けにラップできます。端末のペアリング記録の書き出しや CLI からの IPA の確認も可能です。 |

## 検証状況

自動チェックの対象は、IPC 通信、合成データを使った署名、および macOS のビルドとインストーラの基本動作です。実機へのインストールと Wi-Fi 経由の更新、実際の Apple ID と 2 ファクタ認証、Apple が発行した署名データ、再起動後の自動更新、SIP が有効な環境での Local Mac、クリーンな Mac での Gatekeeper は、引き続き手動検証が必要です。デプロイメントターゲットは macOS 14 です。検証済みの環境と未検証の項目は[実装状況](../STATUS.md)と[手動検証一覧](../manual-tests.md)を参照してください。

## ドキュメント

以下のガイドと macOS アプリの画面は英語です。

- [ユーザーガイド](../usage.md)で署名モード、CLI、トラブルシューティングを確認できます
- [コントリビューションガイド](../../CONTRIBUTING.md)にソースビルド、開発ツール、ローカルチェックをまとめています
- [変更履歴](../../CHANGELOG.md)でリリースの履歴と `main` の変更を確認できます
- [ドキュメント一覧](../README.md)にアーキテクチャ、IPC、リリース手順へのリンクがあります

## セキュリティとライセンス

正規に入手し、署名する権限のある IPA を使用してください。Quantloadly は FairPlay 暗号化を検出し、そのまま保持します。認証情報、秘密鍵、プロビジョニングプロファイル、ペアリング記録、署名成果物は公開しないでください。脆弱性の報告は[セキュリティポリシー](../../SECURITY.md)に従ってください。

Quantloadly は [GPL-3.0-only](../../LICENSE) で公開されています。依存ライブラリのライセンスについては[サードパーティ通知](../../THIRD_PARTY_LICENSES.md)を参照してください。
