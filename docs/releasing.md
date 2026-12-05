# GitHub releases

Quantloadly is distributed as an open-source project through GitHub. Apple Developer Program membership, Developer ID signing, and notarization are **not requirements** for publishing the source or building the project.

## Publishing a source release

1. Confirm the version in `Cargo.toml` (`workspace.package.version`) and update `CHANGELOG.md` and `docs/release-notes/v<version>.md`.
2. Run `just ci`. It checks the built Release app, both installer payloads, and the version in Cargo, Xcode, README and release notes.
3. Review the repository history for credentials, signing material, pairing records, and personal or device data before making the repository public.
4. Commit the release changes and create an annotated version tag, for example `git tag -a v0.1.0 -m "Quantloadly v0.1.0"`. Push the audited release commit and tag to the intended GitHub repository.
5. Optional: build local installers with `just release-local`, then attach `build/Quantloadly-arm64.dmg` and `build/Quantloadly-arm64.pkg` to the release, and publish their SHA-256 digests (`shasum -a 256 build/Quantloadly-arm64.dmg build/Quantloadly-arm64.pkg`) in the release notes. These installers are ad-hoc signed and not notarized.
6. Create a GitHub pre-release from the existing tag. Use the matching release notes. GitHub generates source archives from the tag.

```sh
gh release create v0.1.0 --verify-tag --prerelease --latest=false \
  --title "Quantloadly v0.1.0" --notes-file docs/release-notes/v0.1.0.md \
  build/Quantloadly-arm64.dmg build/Quantloadly-arm64.pkg
```

## Optional local installers

`just release-local` or `./scripts/release.sh --local` builds an arm64 Release app, DMG, and PKG for local testing. These use ad-hoc signatures and may be blocked by macOS.

## Version and tag rules

The canonical version is `quantloadlyd`'s version in `Cargo.toml` (`workspace.package.version`). Use release tags in the form `v<version>` (for example `v0.1.0`). Update the version and `Cargo.lock` as needed, commit, and tag that commit. Never move a published tag; publish a new patch version instead.

## Local build verification

`just release-local` runs `./scripts/release.sh --local`: Release build, ad-hoc signing, DMG and PKG creation, bundle and payload assertions, `hdiutil verify`, and signature verification. It deliberately does not notarize or produce a Homebrew Cask. `./scripts/check-hygiene.sh` checks arm64-only binaries in Debug and Release products, bundle resources, and the forbidden-file list.

## Deferred items

- **Sparkle auto-updates:** not wired up. Updates require downloading the new source or build manually. Add an appcast and signing keys only if a trusted automatic update channel is intentionally introduced.
- **macOS 14 CI:** only `macos-15` currently runs CI. The app targets macOS 14+; that version has not yet been verified by the project.
- **Branch protection:** review and CI discipline are the current release safeguards. Configure repository protections when appropriate.

## Troubleshooting

- **Tag/version mismatch:** update `Cargo.toml` `workspace.package.version`, commit, and create a new tag. Do not move a published tag.
- **Ad-hoc installer blocked:** prefer building from source. If you choose to run an ad-hoc build, only proceed after verifying and trusting the source and artifact; do not disable Gatekeeper globally.
