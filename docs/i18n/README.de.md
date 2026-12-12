<div align="center">
  <img src="../../macos/Quantloadly/Resources/Assets.xcassets/AppIcon.appiconset/icon_128x128@2x.png" width="104" height="104" alt="Quantloadly">

  <h1>Quantloadly</h1>
  <p><strong>iOS-Apps am Mac signieren, installieren und ihre Signaturen erneuern.</strong></p>

  <p>
    <a href="https://github.com/harlequinml/quantloadly/releases">Download</a> ·
    <a href="#schnellstart">Schnellstart</a> ·
    <a href="../README.md">Dokumentation</a>
  </p>
</div>

[English](../../README.md) · [中文](README.zh-CN.md) · [繁體](README.zh-TW.md) · [日本語](README.ja.md) · [한국어](README.ko.md) · **Deutsch** · [Français](README.fr.md) · [Polski](README.pl.md) · [Português](README.pt-BR.md) · [Українська](README.uk.md) · [Русский](README.ru.md)

Quantloadly ist ein quelloffenes Sideloading-Tool für **Macs mit Apple-Chip und macOS 14 oder neuer**. Die native SwiftUI-App verarbeitet IPA-Dateien und kommuniziert mit iPhones und iPads über den lokalen Rust-Daemon `quantloadlyd`.

## Download

**Öffentliche Version `1.0.1`.** [GitHub Releases](https://github.com/harlequinml/quantloadly/releases/tag/v1.0.1) · arm64 DMG · PKG · SHA-256. Die App ist ad hoc signiert. DMG und PKG sind unsigniert und nicht von Apple notarisiert.

## Schnellstart

1. Öffne `Quantloadly.app`. Verbinde ein entsperrtes iPhone oder iPad per USB und tippe auf dem Gerät auf **Vertrauen**, wenn du dazu aufgefordert wirst.
2. Öffne **Sideload**, wähle die `.ipa`-Datei und das Zielgerät aus.
3. Melde dich mit einer Apple-ID an und bestätige die Zwei-Faktor-Authentifizierung bei Bedarf über ein vertrauenswürdiges Gerät oder per SMS. Bei Neuinstallationen ist Remote Anisette standardmäßig aktiviert und kann in den Einstellungen deaktiviert werden. Du kannst auch ein `.p12`-Zertifikat mit einem passenden `.mobileprovision`-Profil verwenden.
4. Starte die Installation. Für die Nutzung über WLAN aktiviere nach dem Koppeln per USB die WLAN-Verbindung für das Gerät im Finder.

Für ein Update dieselbe ursprüngliche Bundle ID, dasselbe Gerät und dasselbe Team auswählen. Die signierte Bundle ID vor dem Update prüfen. Neue Erweiterungen können zusätzliche App IDs erfordern. [v1.0.1](../release-notes/v1.0.1.md)

## Funktionen

| Aufgabe | Möglichkeiten |
| --- | --- |
| **IPA vorbereiten** | Architekturen, FairPlay-Verschlüsselung, Erweiterungen und App-IDs prüfen. Bundle-Metadaten bearbeiten, nicht unterstützte Erweiterungen entfernen und eigene Tweaks einbinden. |
| **Signieren und exportieren** | Eingebettete Erweiterungen, Frameworks und Bibliotheken vor der Haupt-App signieren. Mit Apple-ID oder P12 signieren und installieren oder eine IPA wahlweise mit neuer Signatur exportieren. |
| **Installieren und erneut signieren** | Per USB oder WLAN auf dem iPhone oder iPad installieren. Ein optionales Anmeldeobjekt plant die automatische Neusignierung geeigneter Apps auch bei geschlossenem Hauptfenster. |
| **Lokal arbeiten** | Mit **Local Mac** eine kompatible iOS-App für Apple Silicon verpacken, einen Kopplungsdatensatz exportieren oder eine IPA in der Kommandozeile prüfen. |

## Prüfungen einer früheren Version

Die Maintainer-Prüfung auf einem sauberen Mac mit aktivem SIP und Gatekeeper war erfolgreich. Sie umfasste Apple-ID mit beiden 2FA-Methoden, USB-Installation, automatische WLAN-Erneuerung nach Neustart bei geschlossener App mit erhaltenen App-Daten und echte Apple-Signaturprofile mit Erweiterungen. [Status](../STATUS.md) · [Manual tests](../manual-tests.md).

## Dokumentation

Die wichtigsten Ansichten sind jetzt auch auf Russisch verfügbar.

- [Benutzerhandbuch](../usage.md) für Signaturmodi, CLI und Fehlerbehebung
- [Leitfaden für Beiträge](../../CONTRIBUTING.md) für Quellcode-Builds, Entwicklungstools und lokale Prüfungen
- [Änderungsprotokoll](../../CHANGELOG.md) für Releases und Änderungen auf `main`
- [Dokumentationsübersicht](../README.md) für Architektur, IPC und Veröffentlichung

## Sicherheit und Lizenz

Verwende rechtmäßig bezogene IPA-Dateien, die du signieren darfst. Quantloadly erkennt die FairPlay-Verschlüsselung und lässt sie unverändert. Halte Anmeldedaten, private Schlüssel, Bereitstellungsprofile, Kopplungsdatensätze und Signaturartefakte vertraulich. Melde Schwachstellen gemäß der [Sicherheitsrichtlinie](../../SECURITY.md).

Quantloadly ist unter [GPL-3.0-only](../../LICENSE) lizenziert. Die Lizenzen der Abhängigkeiten findest du in den [Drittanbieterhinweisen](../../THIRD_PARTY_LICENSES.md).
