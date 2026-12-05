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

**Wersja `0.1.4` to wydanie testowe dla deweloperów.** [Wydanie na GitHubie](https://github.com/harlequinml/quantloadly/releases/tag/v0.1.4) zawiera archiwa kodu źródłowego, obraz DMG i pakiet PKG dla arm64. Aplikacja ma podpis ad hoc, a instalatory nie mają notaryzacji Apple, więc macOS może je zablokować. Zweryfikuj opublikowane sumy SHA-256 lub [zbuduj aplikację z kodu źródłowego](../../CONTRIBUTING.md#build-and-test).

## Szybki start

1. Otwórz `Quantloadly.app`. Podłącz odblokowanego iPhone’a lub iPada przez USB i stuknij **Zaufaj**, gdy na urządzeniu pojawi się monit.
2. Otwórz **Sideload**, wybierz plik `.ipa` i wskaż urządzenie docelowe.
3. Zaloguj się za pomocą Apple ID i w razie potrzeby ukończ uwierzytelnianie dwupoziomowe na zaufanym urządzeniu lub przez SMS. Logowanie za pomocą Apple ID wymaga wyraźnej zgody na użycie dostawcy Remote Anisette. Możesz też użyć certyfikatu `.p12` z pasującym profilem `.mobileprovision`.
4. Rozpocznij instalację. Aby używać Wi-Fi, po sparowaniu przez USB włącz połączenie z urządzeniem przez Wi-Fi w Finderze.

## Funkcje

| Zadanie | Możliwości |
| --- | --- |
| **Przygotowanie IPA** | Sprawdź architektury, szyfrowanie FairPlay, rozszerzenia i identyfikatory App ID. Edytuj metadane pakietu, usuwaj nieobsługiwane rozszerzenia i dodawaj własne modyfikacje. |
| **Podpisywanie i eksport** | Podpisuj osadzone rozszerzenia, frameworki i biblioteki przed aplikacją główną. Instaluj po podpisaniu za pomocą Apple ID lub P12 albo eksportuj IPA z opcjonalnym podpisem. |
| **Instalacja i odnawianie podpisu** | Instaluj na iPhonie lub iPadzie przez USB albo Wi-Fi. Opcjonalny program pomocniczy uruchamiany przy logowaniu planuje automatyczne odnawianie podpisów kwalifikujących się aplikacji, także po zamknięciu interfejsu. |
| **Praca lokalna** | Użyj **Local Mac**, aby przygotować zgodną aplikację iOS do uruchomienia na Apple Silicon. Możesz też wyeksportować rekord parowania lub sprawdzić IPA z wiersza poleceń. |

## Weryfikacja

Testy automatyczne obejmują komunikację IPC, podpisywanie na sztucznych danych oraz podstawowe sprawdzenie kompilacji macOS i instalatorów. Ręcznej weryfikacji nadal wymagają instalacje na fizycznych urządzeniach, odnawianie podpisu przez Wi-Fi, rzeczywiste konta Apple ID i uwierzytelnianie dwupoziomowe, materiały do podpisywania wydane przez Apple, automatyczne odnawianie po ponownym uruchomieniu, Local Mac z włączonym SIP oraz Gatekeeper na czystej instalacji macOS. Minimalny system docelowy to macOS 14. Przetestowane środowiska i pozostałe scenariusze opisują [stan implementacji](../STATUS.md) i [lista testów ręcznych](../manual-tests.md).

## Dokumentacja

Poniższe przewodniki i interfejs aplikacji macOS są dostępne po angielsku.

- [Podręcznik użytkownika](../usage.md) opisuje tryby podpisywania, CLI i rozwiązywanie problemów
- [Przewodnik dla współtwórców](../../CONTRIBUTING.md) opisuje kompilację, narzędzia deweloperskie i lokalne testy
- [Dziennik zmian](../../CHANGELOG.md) zawiera historię wydań i zmian na gałęzi `main`
- [Indeks dokumentacji](../README.md) odsyła do opisu architektury, IPC i publikowania wydań

## Bezpieczeństwo i licencja

Używaj legalnie pozyskanych plików IPA, które masz prawo podpisać. Quantloadly wykrywa szyfrowanie FairPlay i pozostawia je bez zmian. Chroń dane logowania, klucze prywatne, profile aprowizacji, rekordy parowania i materiały do podpisywania. Podatności zgłaszaj zgodnie z [polityką bezpieczeństwa](../../SECURITY.md).

Quantloadly jest dostępny na licencji [GPL-3.0-only](../../LICENSE). Licencje zależności znajdują się w [informacjach o komponentach zewnętrznych](../../THIRD_PARTY_LICENSES.md).
