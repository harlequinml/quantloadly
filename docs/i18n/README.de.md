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

**Version `0.1.4` ist eine Entwicklervorschau.** Das [GitHub-Release](https://github.com/harlequinml/quantloadly/releases/tag/v0.1.4) enthält Quellcodearchive sowie ein DMG und ein PKG für arm64. Die App ist ad hoc signiert und die Installationspakete sind nicht von Apple notarisiert. macOS kann sie deshalb blockieren. Prüfe die veröffentlichten SHA-256-Prüfsummen oder [baue die App aus dem Quellcode](../../CONTRIBUTING.md#build-and-test).

## Schnellstart

1. Öffne `Quantloadly.app`. Verbinde ein entsperrtes iPhone oder iPad per USB und tippe auf dem Gerät auf **Vertrauen**, wenn du dazu aufgefordert wirst.
2. Öffne **Sideload**, wähle die `.ipa`-Datei und das Zielgerät aus.
3. Melde dich mit einer Apple-ID an und bestätige die Zwei-Faktor-Authentifizierung bei Bedarf über ein vertrauenswürdiges Gerät oder per SMS. Die Anmeldung erfordert deine ausdrückliche Zustimmung zur Nutzung eines Remote-Anisette-Anbieters. Du kannst auch ein `.p12`-Zertifikat mit einem passenden `.mobileprovision`-Profil verwenden.
4. Starte die Installation. Für die Nutzung über WLAN aktiviere nach dem Koppeln per USB die WLAN-Verbindung für das Gerät im Finder.

## Funktionen

| Aufgabe | Möglichkeiten |
| --- | --- |
| **IPA vorbereiten** | Architekturen, FairPlay-Verschlüsselung, Erweiterungen und App-IDs prüfen. Bundle-Metadaten bearbeiten, nicht unterstützte Erweiterungen entfernen und eigene Tweaks einbinden. |
| **Signieren und exportieren** | Eingebettete Erweiterungen, Frameworks und Bibliotheken vor der Haupt-App signieren. Mit Apple-ID oder P12 signieren und installieren oder eine IPA wahlweise mit neuer Signatur exportieren. |
| **Installieren und erneut signieren** | Per USB oder WLAN auf dem iPhone oder iPad installieren. Ein optionales Anmeldeobjekt plant die automatische Neusignierung geeigneter Apps auch bei geschlossenem Hauptfenster. |
| **Lokal arbeiten** | Mit **Local Mac** eine kompatible iOS-App für Apple Silicon verpacken, einen Kopplungsdatensatz exportieren oder eine IPA in der Kommandozeile prüfen. |

## Verifizierung

Die automatisierten Prüfungen decken die IPC-Kommunikation, künstliche Signatur-Testdaten sowie grundlegende Tests des macOS-Builds und der Installationspakete ab. Manuell zu prüfen sind Installationen auf echten Geräten, die Neusignierung über WLAN, Apple-ID und Zwei-Faktor-Authentifizierung im Livebetrieb, von Apple ausgestelltes Signaturmaterial, die automatische Neusignierung nach einem Neustart, Local Mac mit aktivem SIP sowie Gatekeeper auf einem frisch eingerichteten Mac. Das Bereitstellungsziel ist macOS 14. Getestete Umgebungen und offene Szenarien stehen im [Implementierungsstatus](../STATUS.md) und in der [Liste manueller Prüfungen](../manual-tests.md).

## Dokumentation

Die folgenden Leitfäden und die macOS-Oberfläche sind auf Englisch.

- [Benutzerhandbuch](../usage.md) für Signaturmodi, CLI und Fehlerbehebung
- [Leitfaden für Beiträge](../../CONTRIBUTING.md) für Quellcode-Builds, Entwicklungstools und lokale Prüfungen
- [Änderungsprotokoll](../../CHANGELOG.md) für Releases und Änderungen auf `main`
- [Dokumentationsübersicht](../README.md) für Architektur, IPC und Veröffentlichung

## Sicherheit und Lizenz

Verwende rechtmäßig bezogene IPA-Dateien, die du signieren darfst. Quantloadly erkennt die FairPlay-Verschlüsselung und lässt sie unverändert. Halte Anmeldedaten, private Schlüssel, Bereitstellungsprofile, Kopplungsdatensätze und Signaturartefakte vertraulich. Melde Schwachstellen gemäß der [Sicherheitsrichtlinie](../../SECURITY.md).

Quantloadly ist unter [GPL-3.0-only](../../LICENSE) lizenziert. Die Lizenzen der Abhängigkeiten findest du in den [Drittanbieterhinweisen](../../THIRD_PARTY_LICENSES.md).
