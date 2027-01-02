## Summary

<!-- Describe the change and why it is needed. -->

## Related issue

Closes #

## Type of change

- [ ] Bug fix
- [ ] New feature
- [ ] Documentation
- [ ] Refactor / internal
- [ ] Build, CI, or packaging

## Tests run

<!-- Paste the exact commands and results. -->

```sh
just ci
```

- [ ] `just release-local` (required if packaging or bundle contents changed)

## Checklist

- [ ] `cargo fmt --all -- --check` passes
- [ ] `cargo clippy --locked --workspace --all-targets -- -D warnings` passes
- [ ] `cargo test --locked --workspace` passes
- [ ] `swiftlint lint --strict --config .swiftlint.yml` passes
- [ ] Release build verified locally if packaging changed
- [ ] No secrets, credentials, pairing records, private keys, provisioning profiles, IPAs, or unredacted device identifiers are included
- [ ] Documentation updated (`README.md`, `CHANGELOG.md`, `docs/STATUS.md`) where behavior or verification state changed
- [ ] Commits follow `feat:` / `fix:` / `docs:` / `chore:` style
