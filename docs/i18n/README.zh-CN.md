<div align="center">
  <img src="../../macos/Quantloadly/Resources/Assets.xcassets/AppIcon.appiconset/icon_128x128@2x.png" width="104" height="104" alt="Quantloadly">

  <h1>Quantloadly</h1>
  <p><strong>在 Mac 上为 iOS 应用签名、安装并续签。</strong></p>

  <p>
    <a href="https://github.com/harlequinml/quantloadly/releases">下载</a> ·
    <a href="#快速开始">快速开始</a> ·
    <a href="../README.md">文档</a>
  </p>
</div>

[English](../../README.md) · **中文** · [繁體](README.zh-TW.md) · [日本語](README.ja.md) · [한국어](README.ko.md) · [Deutsch](README.de.md) · [Français](README.fr.md) · [Polski](README.pl.md) · [Português](README.pt-BR.md) · [Українська](README.uk.md) · [Русский](README.ru.md)

Quantloadly 是一款开源侧载工具，适用于运行 **macOS 14 或更高版本的 Apple 芯片 Mac**。原生 SwiftUI 应用通过本地 Rust 守护进程 `quantloadlyd` 处理 IPA 文件，并与 iPhone 和 iPad 通信。

## 下载

**`0.1.4` 版为开发者预览版。** [GitHub 发布页](https://github.com/harlequinml/quantloadly/releases/tag/v0.1.4)提供源码压缩包、arm64 DMG 和 arm64 PKG。应用使用临时签名（ad-hoc），安装包未经 Apple 公证，因此 macOS 可能会阻止其运行。请核对发布页上的 SHA-256 校验值，或[从源码构建](../../CONTRIBUTING.md#build-and-test)。

## 快速开始

1. 打开 `Quantloadly.app`。通过 USB 连接已解锁的 iPhone 或 iPad，并在设备提示时点按**信任**。
2. 打开 **Sideload**，选择 `.ipa` 文件和目标设备。
3. 使用 Apple ID 登录，并按提示通过受信任设备或短信完成双重认证。Apple ID 登录需要明确同意使用 Remote Anisette 服务。也可以使用 `.p12` 证书及匹配的 `.mobileprovision` 描述文件。
4. 开始安装。如需通过 Wi-Fi 使用，请先通过 USB 配对，再在访达中为设备启用 Wi-Fi 连接。

## 主要功能

| 操作 | 功能 |
| --- | --- |
| **准备 IPA** | 检查架构、FairPlay 加密、扩展及 App ID。修改包元数据、移除不受支持的扩展，并注入用户提供的插件。 |
| **签名和导出** | 先签名嵌套扩展、框架和库，再签名主应用。可以使用 Apple ID 或 P12 签名后安装，也可导出 IPA 并选择是否签名。 |
| **安装和续签** | 通过 USB 或 Wi-Fi 安装到 iPhone 或 iPad。可选的登录项助手会在图形界面关闭后为符合条件的应用安排自动续签。 |
| **本地操作** | 使用 **Local Mac** 为兼容的 iOS 应用创建 Apple 芯片 Mac 上的封装应用，也可导出设备配对记录或通过命令行检查 IPA。 |

## 验证状态

自动化检查涵盖 IPC 通信、模拟签名样本，以及 macOS 构建和安装包的冒烟测试。真机安装和 Wi-Fi 续签、真实 Apple ID 和双重认证、Apple 签发的签名材料、重启后的自动续签、启用 SIP 时的 Local Mac，以及干净系统上的 Gatekeeper 检查仍需手动验证。最低部署版本为 macOS 14。已测试环境和待验证场景见[实现状态](../STATUS.md)及[手动验证清单](../manual-tests.md)。

## 文档

以下指南和 macOS 应用界面使用英语。

- [使用指南](../usage.md)介绍签名模式、命令行及故障排查
- [贡献指南](../../CONTRIBUTING.md)介绍源码构建、开发工具和本地检查
- [更新日志](../../CHANGELOG.md)记录发布历史及 `main` 分支上的改动
- [文档索引](../README.md)汇总架构、IPC 和发布文档

## 安全与许可

请使用合法取得且获授权签名的 IPA。Quantloadly 会检测 FairPlay 加密并保持原样。请妥善保管凭据、私钥、描述文件、配对记录及签名产物。报告漏洞请遵循[安全政策](../../SECURITY.md)。

Quantloadly 采用 [GPL-3.0-only](../../LICENSE) 开源许可。依赖许可证见[第三方许可声明](../../THIRD_PARTY_LICENSES.md)。
