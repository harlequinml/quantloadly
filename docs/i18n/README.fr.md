<div align="center">
  <img src="../../macos/Quantloadly/Resources/Assets.xcassets/AppIcon.appiconset/icon_128x128@2x.png" width="104" height="104" alt="Quantloadly">

  <h1>Quantloadly</h1>
  <p><strong>Signez, installez et renouvelez la signature de vos apps iOS depuis votre Mac.</strong></p>

  <p>
    <a href="https://github.com/harlequinml/quantloadly/releases">Téléchargement</a> ·
    <a href="#démarrage-rapide">Démarrage rapide</a> ·
    <a href="../README.md">Documentation</a>
  </p>
</div>

[English](../../README.md) · [中文](README.zh-CN.md) · [繁體](README.zh-TW.md) · [日本語](README.ja.md) · [한국어](README.ko.md) · [Deutsch](README.de.md) · **Français** · [Polski](README.pl.md) · [Português](README.pt-BR.md) · [Українська](README.uk.md) · [Русский](README.ru.md)

Quantloadly est un outil libre d’installation d’apps hors de l’App Store destiné aux **Mac à puce Apple sous macOS 14 ou version ultérieure**. Son application native en SwiftUI utilise un service Rust local, `quantloadlyd`, pour traiter les fichiers IPA et communiquer avec les iPhone et iPad.

## Téléchargement

**La version `0.1.4` est un aperçu destiné aux développeurs.** La [version publiée sur GitHub](https://github.com/harlequinml/quantloadly/releases/tag/v0.1.4) comprend les archives du code source, un DMG et un PKG pour arm64. L’application utilise une signature ad hoc et les installateurs ne sont pas notarisés par Apple. macOS peut donc les bloquer. Vérifiez les empreintes SHA-256 publiées ou [compilez à partir du code source](../../CONTRIBUTING.md#build-and-test).

## Démarrage rapide

1. Ouvrez `Quantloadly.app`. Branchez un iPhone ou un iPad déverrouillé en USB et touchez **Se fier** lorsque l’appareil vous le demande.
2. Ouvrez **Sideload**, puis sélectionnez le fichier `.ipa` et l’appareil cible.
3. Connectez-vous avec un identifiant Apple et effectuez, si nécessaire, l’authentification à deux facteurs depuis un appareil de confiance ou par SMS. Cette connexion exige votre consentement explicite à l’utilisation d’un fournisseur Remote Anisette. Vous pouvez aussi utiliser un certificat `.p12` avec un profil `.mobileprovision` correspondant.
4. Lancez l’installation. Pour utiliser le Wi-Fi, activez la connexion Wi-Fi de l’appareil dans le Finder après l’avoir jumelé en USB.

## Fonctionnalités

| Tâche | Possibilités |
| --- | --- |
| **Préparer un IPA** | Examiner les architectures, le chiffrement FairPlay, les extensions et les identifiants d’app. Modifier les métadonnées du bundle, retirer les extensions non prises en charge et injecter des tweaks fournis par l’utilisateur. |
| **Signer et exporter** | Signer les extensions, frameworks et bibliothèques intégrés avant l’app principale. Installer avec une signature via un identifiant Apple ou un certificat P12, ou exporter un IPA avec ou sans nouvelle signature. |
| **Installer et renouveler la signature** | Installer sur un iPhone ou un iPad en USB ou en Wi-Fi. Un élément d’ouverture facultatif planifie le renouvellement automatique des signatures des apps admissibles lorsque l’interface est fermée. |
| **Travailler en local** | Utiliser **Local Mac** pour créer un conteneur autour d’une app iOS compatible sur un Mac à puce Apple, exporter des données de jumelage ou examiner un IPA en ligne de commande. |

## Vérification

Les tests automatisés couvrent le transport IPC, la signature avec des données de synthèse et les vérifications de base de la compilation macOS et des installateurs. Restent à vérifier manuellement les installations sur des appareils physiques, le renouvellement en Wi-Fi, l’identifiant Apple et l’authentification à deux facteurs en conditions réelles, les éléments de signature émis par Apple, le renouvellement automatique après redémarrage, Local Mac avec SIP activée et Gatekeeper sur une installation propre. La cible de déploiement est macOS 14. Consultez l’[état de l’implémentation](../STATUS.md) et la [liste des vérifications manuelles](../manual-tests.md) pour les environnements testés et les scénarios restants.

## Documentation

Les guides ci-dessous et l’interface de l’app macOS sont en anglais.

- [Guide d’utilisation](../usage.md) pour les modes de signature, la ligne de commande et le dépannage
- [Guide de contribution](../../CONTRIBUTING.md) pour la compilation, les outils de développement et les vérifications locales
- [Historique des modifications](../../CHANGELOG.md) pour les versions publiées et les changements sur `main`
- [Index de la documentation](../README.md) pour l’architecture, l’IPC et la publication

## Sécurité et licence

Utilisez des fichiers IPA obtenus légalement et que vous êtes autorisé à signer. Quantloadly détecte le chiffrement FairPlay et le laisse intact. Gardez confidentiels les identifiants, clés privées, profils de provisionnement, données de jumelage et fichiers de signature. Pour signaler une faille, suivez la [politique de sécurité](../../SECURITY.md).

Quantloadly est distribué sous licence [GPL-3.0-only](../../LICENSE). Les licences des dépendances figurent dans les [mentions relatives aux composants tiers](../../THIRD_PARTY_LICENSES.md).
