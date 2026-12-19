set shell := ["zsh", "-cu"]

export PATH := "/opt/homebrew/opt/rustup/bin:" + env_var("HOME") + "/.cargo/bin:" + env_var("PATH")

default:
    @just --list

fmt:
    cargo fmt --all

fmt-check:
    cargo fmt --all -- --check

clippy:
    cargo clippy --locked --workspace --all-targets -- -D warnings

test-rust:
    cargo test --locked --workspace

deny:
    cargo deny --locked check

build-rust:
    cargo build --locked -p quantloadlyd

build-rust-release:
    cargo build --locked --release -p quantloadlyd

test-swift:
    cargo build --locked -p quantloadlyd --features test-rpc
    QUANTLOADLYD_BIN="{{justfile_directory()}}/target/debug/quantloadlyd" swift test --package-path macos/Quantloadly

lint-swift:
    swiftlint lint --strict --config .swiftlint.yml

build-app: build-rust
    cd macos/Quantloadly && xcodegen generate --spec project.yml
    xcodebuild -project macos/Quantloadly/Quantloadly.xcodeproj -scheme Quantloadly -configuration Debug -arch arm64 -derivedDataPath macos/Quantloadly/build CODE_SIGNING_ALLOWED=NO build
    python3 scripts/third-party-notices.py > macos/Quantloadly/build/Build/Products/Debug/Quantloadly.app/Contents/Resources/ThirdPartyNotices.txt
    codesign --force --sign - macos/Quantloadly/build/Build/Products/Debug/Quantloadly.app/Contents/MacOS/quantloadlyd
    codesign --force --sign - macos/Quantloadly/build/Build/Products/Debug/Quantloadly.app/Contents/Helpers/QuantloadlyDaemon.app/Contents/MacOS/QuantloadlyDaemon
    codesign --force --sign - macos/Quantloadly/build/Build/Products/Debug/Quantloadly.app/Contents/Helpers/QuantloadlyDaemon.app
    codesign --force --sign - macos/Quantloadly/build/Build/Products/Debug/Quantloadly.app
    codesign --verify --deep --strict --verbose=2 macos/Quantloadly/build/Build/Products/Debug/Quantloadly.app

check-hygiene:
    chmod +x scripts/check-hygiene.sh
    ./scripts/check-hygiene.sh

release-local:
    chmod +x scripts/release.sh
    ./scripts/release.sh --local

test-bundle: release-local
    python3 tests/audit/smoke_bundle.py macos/Quantloadly/build/Build/Products/Release/Quantloadly.app --dmg build/Quantloadly-arm64.dmg --pkg build/Quantloadly-arm64.pkg

ci: fmt-check clippy test-rust deny test-swift lint-swift build-app test-bundle check-hygiene
