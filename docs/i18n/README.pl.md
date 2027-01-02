<div align="center">
  <img src="../../macos/Quantloadly/Resources/Assets.xcassets/AppIcon.appiconset/icon_128x128@2x.png" width="104" height="104" alt="Quantloadly">

  <h1>Quantloadly</h1>
  <p><strong>Podpisuj i instaluj aplikacje iOS oraz odnawiaj ich podpisy z Maca.</strong></p>

  <p>
    <a href="https://github.com/harlequinml/quantloadly/releases">Pobieranie</a> ·
    <a href="#szybki-start">Szybki start</a> ·
    <a href="../README.md">Dokumentacja</a>
  </p>
</div>

[English](../../README.md) · [中文](README.zh-CN.md) · [繁體](README.zh-TW.md) · [日本語](README.ja.md) · [한국어](README.ko.md) · [Deutsch](README.de.md) · [Français](README.fr.md) · **Polski** · [Português](README.pt-BR.md) · [Українська](README.uk.md) · [Русский](README.ru.md)

Quantloadly to otwartoźródłowe narzędzie do instalowania aplikacji spoza App Store na **Macach z układem Apple Silicon i systemem macOS 14 lub nowszym**. Natywna aplikacja SwiftUI korzysta z lokalnego demona `quantloadlyd` napisanego w Rust, aby przetwarzać pliki IPA i komunikować się z iPhone’ami oraz iPadami.

## Pobieranie

**Wersja `1.2.7`.** [GitHub Releases](https://github.com/harlequinml/quantloadly/releases) · arm64 DMG · PKG · SHA-256. Aplikacja jest podpisana ad hoc. Pliki DMG i PKG są niepodpisane i bez notaryzacji Apple.

## Szybki start

1. Otwórz `Quantloadly.app`. Podłącz odblokowanego iPhone’a lub iPada przez USB i stuknij **Zaufaj**, gdy na urządzeniu pojawi się monit.
2. Otwórz **Sideload**, wybierz plik `.ipa` i wskaż urządzenie docelowe.
3. Zaloguj się za pomocą Apple ID i w razie potrzeby ukończ uwierzytelnianie dwupoziomowe na zaufanym urządzeniu lub przez SMS. W nowych instalacjach Remote Anisette jest domyślnie włączone i można je wyłączyć w ustawieniach. Możesz też użyć certyfikatu `.p12` z pasującym profilem `.mobileprovision`.
4. Rozpocznij instalację. Aby używać Wi-Fi, po sparowaniu przez USB włącz połączenie z urządzeniem przez Wi-Fi w Finderze.

Aby zaktualizować aplikację, wybierz IPA z tym samym pierwotnym Bundle ID, to samo urządzenie i zespół. Sprawdź końcowy Bundle ID. Nowe rozszerzenia mogą wymagać dodatkowych App ID. [v1.2.7](../release-notes/v1.2.7.md)

## Funkcje

| Zadanie | Możliwości |
| --- | --- |
| **Przygotowanie IPA** | Sprawdź architektury, szyfrowanie FairPlay, rozszerzenia i identyfikatory App ID. Edytuj metadane pakietu, usuwaj nieobsługiwane rozszerzenia i dodawaj własne modyfikacje. |
| **Podpisywanie i eksport** | Podpisuj osadzone rozszerzenia, frameworki i biblioteki przed aplikacją główną. Instaluj po podpisaniu za pomocą Apple ID lub P12 albo eksportuj IPA z opcjonalnym podpisem. |
| **Instalacja i odnawianie podpisu** | Instaluj na iPhonie lub iPadzie przez USB albo Wi-Fi. Opcjonalny program pomocniczy uruchamiany przy logowaniu planuje automatyczne odnawianie podpisów kwalifikujących się aplikacji, także po zamknięciu interfejsu. |
| **Praca lokalna** | Użyj **Local Mac (funkcja eksperymentalna)**, aby przygotować zgodną aplikację iOS do uruchomienia na Apple Silicon. Możesz też wyeksportować rekord parowania lub sprawdzić IPA z wiersza poleceń. |

## Testy wcześniejszej wersji

Opiekun projektu potwierdził na czystym Macu z włączonymi SIP i Gatekeeperem obie metody 2FA Apple ID, instalację przez USB, odnowienie przez Wi-Fi po restarcie przy zamkniętym GUI z zachowaniem danych oraz podpisanie aplikacji z rozszerzeniami przy użyciu rzeczywistych profili Apple. [Status](../STATUS.md) · [Manual tests](../manual-tests.md).

## Dokumentacja

Cały interfejs jest dostępny również po rosyjsku.

- [Podręcznik użytkownika](../usage.md) opisuje tryby podpisywania, CLI i rozwiązywanie problemów
- [Przewodnik dla współtwórców](../../CONTRIBUTING.md) opisuje kompilację, narzędzia deweloperskie i lokalne testy
- [Dziennik zmian](../../CHANGELOG.md) zawiera historię wydań i zmian na gałęzi `main`
- [Indeks dokumentacji](../README.md) odsyła do opisu architektury, IPC i publikowania wydań

## Bezpieczeństwo i licencja

Używaj legalnie pozyskanych plików IPA, które masz prawo podpisać. Quantloadly wykrywa szyfrowanie FairPlay i pozostawia je bez zmian. Chroń dane logowania, klucze prywatne, profile aprowizacji, rekordy parowania i materiały do podpisywania. Podatności zgłaszaj zgodnie z [polityką bezpieczeństwa](../../SECURITY.md).

Quantloadly jest dostępny na licencji [GPL-3.0-only](../../LICENSE). Licencje zależności znajdują się w [informacjach o komponentach zewnętrznych](../../THIRD_PARTY_LICENSES.md).
