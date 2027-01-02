# Publishing Quantloadly

Quantloadly publishes tagged source through GitHub Releases. Public releases include the ad-hoc-signed arm64 app in unsigned DMG and PKG containers. The [latest release](https://github.com/harlequinml/quantloadly/releases/latest) includes both installers, with SHA-256 digests.

## Prepare the release

1. Update `workspace.package.version` in [Cargo.toml](../Cargo.toml), the XcodeGen `MARKETING_VERSION` in [project.yml](../macos/Quantloadly/project.yml), and the workspace package entries in `Cargo.lock` and `fuzz/Cargo.lock`.
2. Update the [changelog](../CHANGELOG.md), add `docs/release-notes/v<version>.md` and remove the file of the previous version, which stays on GitHub Releases, and update the release references in the [README](../README.md) and [implementation status](STATUS.md). The bundle smoke test checks the README version and matching release-note heading.
3. Run `just ci` on Apple Silicon. The GitHub Actions workflow is disabled, so also run the checks that only it covered: `shellcheck scripts/*.sh`, `cargo check --manifest-path fuzz/Cargo.toml --bins`, `cargo check --locked -p ql-store --features keychain`, `cargo check --locked --workspace --all-targets` with Rust 1.89, and `gitleaks dir --redact --no-banner .` in a clean checkout. Record what the automated checks cover, and use the [manual verification matrix](manual-tests.md) for any compatibility claims that require live devices or services.
4. Check that the release commit and assets contain no credentials, private signing material, or personal device data. Commit the changes and create an annotated `v<version>` tag. Publish a new version if an existing tag needs a correction.

## Build the release installers

Run `just release-local` or `./scripts/release.sh --local`. The script builds the Release app under `macos/Quantloadly/build/Build/Products/Release/` and puts both installers in `build/`. The app bundle is ad-hoc signed. The DMG and PKG are unsigned and unnotarized. The script writes `build/SHA256SUMS`.

```sh
shasum -a 256 build/Quantloadly-arm64.dmg build/Quantloadly-arm64.pkg
```

Include the digests and verification scope in the release description. Use `just test-bundle` to rebuild and verify the app, DMG, and PKG.

## Publish on GitHub

Push the audited release commit and annotated tag, then create a GitHub release for that existing tag. GitHub generates source archives automatically. The following example publishes a regular release with both installers and their checksums.

```sh
tag=vX.Y.Z
gh release create "$tag" --verify-tag \
  --title "Quantloadly $tag" --notes-file "docs/release-notes/$tag.md" \
  build/Quantloadly-arm64.dmg build/Quantloadly-arm64.pkg build/SHA256SUMS
```

Installed copies offer the release marked as latest as soon as it is published. They need the tag `vX.Y.Z` and the asset name `Quantloadly-arm64.dmg`. Keep both, and do not publish an unfinished release as latest.

After publication, update the version of the latest published release in [STATUS.md](STATUS.md).

Quantloadly is published exclusively on GitHub Releases. Downloads and updates come from GitHub Releases or a local source build.
