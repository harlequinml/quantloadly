# Publishing Quantloadly

Quantloadly publishes tagged source through GitHub Releases. Developer preview releases may also carry local arm64 DMG and PKG assets. The published [v0.1.4 release](https://github.com/harlequinml/quantloadly/releases/tag/v0.1.4) includes both installers, with SHA-256 digests.

## Prepare the release

1. Update `workspace.package.version` in [Cargo.toml](../Cargo.toml), the XcodeGen `MARKETING_VERSION` in [project.yml](../macos/Quantloadly/project.yml), and the workspace package entries in `Cargo.lock`.
2. Update the [changelog](../CHANGELOG.md), add `docs/release-notes/v<version>.md`, and update the release references in the [English README](../README.md), its [translations](i18n/), and [implementation status](STATUS.md). The bundle smoke test checks the README version and matching release-note heading.
3. Run `just ci` on Apple Silicon. Record what the automated checks cover, and use the [manual verification matrix](manual-tests.md) for any compatibility claims that require live devices or services.
4. Check that the release commit and assets contain no credentials, private signing material, or personal device data. Commit the changes and create an annotated `v<version>` tag. Publish a new version if an existing tag needs a correction.

## Build optional installers

Run `just release-local` or `./scripts/release.sh --local`. The script builds the Release app under `macos/Quantloadly/build/Build/Products/Release/` and puts both installers in `build/`. The app bundle is ad-hoc signed. The local DMG and PKG lack Developer ID signing and notarization, so macOS may block them.

```sh
shasum -a 256 build/Quantloadly-arm64.dmg build/Quantloadly-arm64.pkg
```

Include the digests and verification scope in the release description. Use `just test-bundle` to rebuild and verify the app, DMG, and PKG.

## Publish on GitHub

Push the audited release commit and annotated tag, then create a GitHub release for that existing tag. GitHub generates source archives automatically. The following example publishes a pre-release with both local assets. Use the intended version and release classification.

```sh
tag=v0.1.5
gh release create "$tag" --verify-tag --prerelease --latest=false \
  --title "Quantloadly $tag" --notes-file "docs/release-notes/$tag.md" \
  build/Quantloadly-arm64.dmg build/Quantloadly-arm64.pkg
```

## Developer ID distribution

The separate `./scripts/release.sh --distribution` mode requires `DEVELOPER_ID_APP`, `DEVELOPER_ID_INSTALLER`, `NOTARY_PROFILE`, and a positive integer `QL_BUILD_NUMBER`. It signs the distribution assets, submits them to Apple for notarization, validates stapled tickets and Gatekeeper assessments, and produces a checksum file and a Homebrew Cask definition. The repository's CI workflow runs only local packaging. The currently published preview uses the local packaging path.

Source publishing and local builds require neither Apple Developer Program membership nor notarization. Quantloadly currently has no Sparkle update channel. Download or build a new version to update.
