<div align="center">
  <img src="../../macos/Quantloadly/Resources/Assets.xcassets/AppIcon.appiconset/icon_128x128@2x.png" width="104" height="104" alt="Quantloadly">

  <h1>Quantloadly</h1>
  <p><strong>Mac에서 iOS 앱을 서명하고 설치하고 서명을 갱신하세요.</strong></p>

  <p>
    <a href="https://github.com/harlequinml/quantloadly/releases">다운로드</a> ·
    <a href="#빠른-시작">빠른 시작</a> ·
    <a href="../README.md">문서</a>
  </p>
</div>

[English](../../README.md) · [中文](README.zh-CN.md) · [繁體](README.zh-TW.md) · [日本語](README.ja.md) · **한국어** · [Deutsch](README.de.md) · [Français](README.fr.md) · [Polski](README.pl.md) · [Português](README.pt-BR.md) · [Українська](README.uk.md) · [Русский](README.ru.md)

Quantloadly는 **macOS 14 이상을 실행하는 Apple Silicon Mac**용 오픈 소스 사이드로딩 도구입니다. 네이티브 SwiftUI 앱은 Rust로 작성된 로컬 데몬 `quantloadlyd`를 통해 IPA 파일을 처리하고 iPhone 및 iPad와 통신합니다.

## 다운로드

**공개 릴리스 `1.0.1`.** [GitHub Releases](https://github.com/harlequinml/quantloadly/releases/tag/v1.0.1) · arm64 DMG · PKG · SHA-256. 앱에는 ad-hoc 서명이 적용되며, DMG와 PKG는 서명되지 않았고 Apple 공증을 받지 않았습니다.

## 빠른 시작

1. `Quantloadly.app`을 실행합니다. 잠금이 해제된 iPhone 또는 iPad를 USB로 연결하고 기기에 메시지가 표시되면 **신뢰**를 누릅니다.
2. **Sideload**에서 `.ipa` 파일과 대상 기기를 선택합니다.
3. Apple ID로 로그인합니다. 요청이 표시되면 신뢰하는 기기나 SMS로 이중 인증을 완료합니다. 새로 설치하면 Remote Anisette가 기본적으로 활성화되며 설정에서 끌 수 있습니다. 대신 `.p12` 인증서와 그에 맞는 `.mobileprovision` 프로파일을 사용할 수도 있습니다.
4. 설치를 시작합니다. Wi-Fi로 연결하려면 USB로 페어링한 뒤 Finder에서 해당 기기의 Wi-Fi 연결을 활성화합니다.

업데이트할 때는 원래 Bundle ID가 같은 IPA와 기존 기기 및 팀을 선택하세요. 서명에 사용할 Bundle ID를 확인하세요. 새 확장 프로그램에는 추가 App ID가 필요할 수 있습니다. [v1.0.1](../release-notes/v1.0.1.md)

## 주요 기능

| 작업 | 기능 |
| --- | --- |
| **IPA 준비** | 아키텍처, FairPlay 암호화, 확장 프로그램 및 App ID를 확인합니다. 번들 메타데이터를 편집하고, 지원되지 않는 확장을 제거하고, 사용자가 제공한 트윅을 삽입할 수 있습니다. |
| **서명 및 내보내기** | 포함된 확장, 프레임워크 및 라이브러리를 먼저 서명한 후 기본 앱을 서명합니다. Apple ID나 P12로 서명해 설치하거나, 서명 여부를 선택해 IPA를 내보낼 수 있습니다. |
| **설치 및 갱신** | USB 또는 Wi-Fi로 iPhone이나 iPad에 설치합니다. 선택적으로 사용하는 로그인 항목 도우미는 GUI를 닫은 뒤에도 대상 앱의 서명 자동 갱신을 예약합니다. |
| **로컬에서 사용** | **Local Mac**으로 호환되는 iOS 앱을 Apple Silicon에서 실행할 수 있도록 래핑하고, 기기의 페어링 기록을 내보내거나 CLI로 IPA를 검사할 수 있습니다. |

## 이전 버전 검증 결과

관리자는 SIP와 Gatekeeper가 활성화된 초기 상태의 Mac에서 Apple ID의 두 가지 2FA 방식, USB 설치, 재부팅 후 GUI를 닫은 상태에서의 Wi-Fi 갱신과 앱 데이터 유지, 실제 Apple 프로파일을 사용한 확장 앱 서명을 확인했습니다. [Status](../STATUS.md) · [Manual tests](../manual-tests.md).

## 문서

주요 화면은 러시아어도 지원합니다.

- 서명 모드, CLI, 문제 해결은 [사용자 가이드](../usage.md)
- 소스 빌드, 개발 도구, 로컬 검사는 [기여 가이드](../../CONTRIBUTING.md)
- 릴리스 이력과 `main`의 변경 사항은 [변경 기록](../../CHANGELOG.md)
- 아키텍처, IPC, 릴리스 절차는 [문서 목록](../README.md)

## 보안 및 라이선스

합법적으로 확보했으며 서명할 권한이 있는 IPA를 사용하세요. Quantloadly는 FairPlay 암호화를 감지하고 그대로 유지합니다. 자격 증명, 개인 키, 프로비저닝 프로파일, 페어링 기록 및 서명 결과물을 비공개로 유지하세요. 취약점은 [보안 정책](../../SECURITY.md)에 따라 신고하세요.

Quantloadly는 [GPL-3.0-only](../../LICENSE) 라이선스의 오픈 소스입니다. 의존성 라이선스는 [서드파티 고지](../../THIRD_PARTY_LICENSES.md)를 참고하세요.
