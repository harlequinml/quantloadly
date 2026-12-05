<div align="center">
  <img src="../../macos/Quantloadly/Resources/Assets.xcassets/AppIcon.appiconset/icon_128x128@2x.png" width="104" height="104" alt="Quantloadly">

  <h1>Quantloadly</h1>
  <p><strong>在 Mac 上簽署、安裝及更新 iOS App 的簽署效期。</strong></p>

  <p>
    <a href="https://github.com/harlequinml/quantloadly/releases">下載</a> ·
    <a href="#快速入門">快速入門</a> ·
    <a href="../README.md">文件</a>
  </p>
</div>

[English](../../README.md) · [中文](README.zh-CN.md) · **繁體** · [日本語](README.ja.md) · [한국어](README.ko.md) · [Deutsch](README.de.md) · [Français](README.fr.md) · [Polski](README.pl.md) · [Português](README.pt-BR.md) · [Українська](README.uk.md) · [Русский](README.ru.md)

Quantloadly 是開放原始碼的側載工具，適用於執行 **macOS 14 或更新版本、配備 Apple 晶片的 Mac**。原生 SwiftUI App 透過本機 Rust 常駐程式 `quantloadlyd` 處理 IPA 檔案，並與 iPhone 和 iPad 通訊。

## 下載

**`0.1.4` 是開發者預覽版。** [GitHub 發行頁面](https://github.com/harlequinml/quantloadly/releases/tag/v0.1.4)提供原始碼壓縮檔、arm64 DMG 和 arm64 PKG。App 採用臨時簽署（ad-hoc），安裝套件未經 Apple 公證，因此 macOS 可能會阻擋。請核對發行頁面上的 SHA-256 雜湊值，或[從原始碼建置](../../CONTRIBUTING.md#build-and-test)。

## 快速入門

1. 開啟 `Quantloadly.app`。透過 USB 連接已解鎖的 iPhone 或 iPad，並在裝置提示時點一下**信任**。
2. 開啟 **Sideload**，選取 `.ipa` 檔案和目標裝置。
3. 使用 Apple ID 登入，並依提示透過受信任裝置或簡訊完成雙重認證。使用 Apple ID 登入前，須明確同意使用 Remote Anisette 服務。也可以使用 `.p12` 憑證和相符的 `.mobileprovision` 描述檔。
4. 開始安裝。若要使用 Wi-Fi，請先透過 USB 配對，再於 Finder 為裝置啟用 Wi-Fi 連線。

## 主要功能

| 操作 | 功能 |
| --- | --- |
| **準備 IPA** | 檢查架構、FairPlay 加密、延伸功能及 App ID。編輯套件中繼資料、移除不支援的延伸功能，並注入使用者提供的 tweak。 |
| **簽署與匯出** | 先簽署巢狀延伸功能、框架和程式庫，再簽署主 App。可使用 Apple ID 或 P12 簽署後安裝，也可匯出 IPA 並選擇是否簽署。 |
| **安裝與續簽** | 透過 USB 或 Wi-Fi 安裝到 iPhone 或 iPad。選用的登入項目輔助程式可在關閉介面後，為符合條件的 App 排程自動續簽。 |
| **在本機使用** | 使用 **Local Mac** 在 Apple 晶片 Mac 上封裝相容的 iOS App，也可匯出裝置配對記錄，或透過命令列檢查 IPA。 |

## 驗證狀態

自動化檢查涵蓋 IPC 通訊、模擬簽署樣本，以及 macOS 建置和安裝套件的基本測試。實體裝置安裝與 Wi-Fi 續簽、真實 Apple ID 與雙重認證、Apple 核發的簽署資料、重新開機後的自動續簽、啟用 SIP 時的 Local Mac，以及乾淨系統上的 Gatekeeper 檢查，仍需手動驗證。最低部署版本為 macOS 14。已測試環境及待驗證情境請見[實作狀態](../STATUS.md)與[手動驗證清單](../manual-tests.md)。

## 文件

下列指南及 macOS App 介面使用英文。

- [使用手冊](../usage.md)說明簽署模式、命令列與疑難排解
- [貢獻指南](../../CONTRIBUTING.md)說明原始碼建置、開發工具與本機檢查
- [變更記錄](../../CHANGELOG.md)收錄發行歷程及 `main` 分支上的變更
- [文件索引](../README.md)整理架構、IPC 與發行文件

## 安全與授權

請使用合法取得且有權簽署的 IPA。Quantloadly 會偵測 FairPlay 加密並保留原狀。請妥善保管帳號憑證、私密金鑰、描述檔、配對記錄及簽署產物。回報弱點請遵循[安全政策](../../SECURITY.md)。

Quantloadly 以 [GPL-3.0-only](../../LICENSE) 授權開放原始碼。相依套件的授權請見[第三方授權聲明](../../THIRD_PARTY_LICENSES.md)。
