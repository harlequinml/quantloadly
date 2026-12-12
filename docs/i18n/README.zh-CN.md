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

**公开发行版 `1.0.1`.** [GitHub Releases](https://github.com/harlequinml/quantloadly/releases/tag/v1.0.1) · arm64 DMG · PKG · SHA-256. 应用使用 ad-hoc 签名。DMG 和 PKG 容器没有签名，也未经过 Apple 公证。

## 快速开始

1. 打开 `Quantloadly.app`。通过 USB 连接已解锁的 iPhone 或 iPad，并在设备提示时点按**信任**。
2. 打开 **Sideload**，选择 `.ipa` 文件和目标设备。
3. 使用 Apple ID 登录，并按提示通过受信任设备或短信完成双重认证。全新安装时，Remote Anisette 默认开启，可在设置中关闭。也可以使用 `.p12` 证书及匹配的 `.mobileprovision` 描述文件。
4. 开始安装。如需通过 Wi-Fi 使用，请先通过 USB 配对，再在访达中为设备启用 Wi-Fi 连接。

更新时，请选择原始 Bundle ID 相同的 IPA、同一台设备和原来的开发团队，并确认签名后的 Bundle ID。新增扩展可能需要额外的 App ID。 [v1.0.1](../release-notes/v1.0.1.md)

## 主要功能

| 操作 | 功能 |
| --- | --- |
| **准备 IPA** | 检查架构、FairPlay 加密、扩展及 App ID。修改包元数据、移除不受支持的扩展，并注入用户提供的插件。 |
| **签名和导出** | 先签名嵌套扩展、框架和库，再签名主应用。可以使用 Apple ID 或 P12 签名后安装，也可导出 IPA 并选择是否签名。 |
| **安装和续签** | 通过 USB 或 Wi-Fi 安装到 iPhone 或 iPad。可选的登录项助手会在图形界面关闭后为符合条件的应用安排自动续签。 |
| **本地操作** | 使用 **Local Mac** 为兼容的 iOS 应用创建 Apple 芯片 Mac 上的封装应用，也可导出设备配对记录或通过命令行检查 IPA。 |

## 早期版本验证记录

维护者在启用 SIP 和 Gatekeeper 的全新 Mac 上验证了 Apple ID 的两种双重认证方式、USB 安装、重启后关闭界面时通过 Wi-Fi 自动续签及数据保留，以及使用真实 Apple 描述文件为带扩展的应用签名。 [Status](../STATUS.md) · [Manual tests](../manual-tests.md).

## 文档

主要界面也已支持俄语。

- [使用指南](../usage.md)介绍签名模式、命令行及故障排查
- [贡献指南](../../CONTRIBUTING.md)介绍源码构建、开发工具和本地检查
- [更新日志](../../CHANGELOG.md)记录发布历史及 `main` 分支上的改动
- [文档索引](../README.md)汇总架构、IPC 和发布文档

## 安全与许可

请使用合法取得且获授权签名的 IPA。Quantloadly 会检测 FairPlay 加密并保持原样。请妥善保管凭据、私钥、描述文件、配对记录及签名产物。报告漏洞请遵循[安全政策](../../SECURITY.md)。

Quantloadly 采用 [GPL-3.0-only](../../LICENSE) 开源许可。依赖许可证见[第三方许可声明](../../THIRD_PARTY_LICENSES.md)。
