//! Synthetic golden-IPA end-to-end test: unpack, preflight, §7.4 patch, Mach-O LC_LOAD_DYLIB
//! tweak injection, inside-out `apple-codesign 0.29.0` signing, repack, and `codesign --verify --deep --strict`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use ql_ipa::archive::{pack_ipa, unpack_ipa_safe};
use ql_ipa::{PatchRecipe, analyze_app_bundle, apply_patch_recipe};
use ql_sign::{SigningIdentity, sign_app_bundle_inside_out};

fn build_synthetic_golden_ipa(work_dir: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let src_root = work_dir.join("golden_src");
    let app = src_root.join("Payload/GoldenApp.app");
    let ext = app.join("PlugIns/GoldenExt.appex");
    std::fs::create_dir_all(&ext).unwrap();

    let main_c = work_dir.join("main.c");
    let tweak_c = work_dir.join("tweak.c");
    std::fs::write(&main_c, "int main(void) { return 0; }\n").unwrap();
    std::fs::write(&tweak_c, "int ql_golden_tweak(void) { return 7; }\n").unwrap();

    let status = Command::new("clang")
        .args([
            "-arch",
            "arm64",
            "-mmacosx-version-min=14.0",
            "-Wl,-headerpad_max_install_names",
            main_c.to_str().unwrap(),
            "-o",
            app.join("GoldenApp").to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(status.success(), "clang main failed");

    let status = Command::new("clang")
        .args([
            "-arch",
            "arm64",
            "-mmacosx-version-min=14.0",
            main_c.to_str().unwrap(),
            "-o",
            ext.join("GoldenExt").to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(status.success(), "clang ext failed");

    let tweak_dylib = work_dir.join("libgoldentweak.dylib");
    let status = Command::new("clang")
        .args([
            "-arch",
            "arm64",
            "-mmacosx-version-min=14.0",
            "-dynamiclib",
            "-install_name",
            "@rpath/libgoldentweak.dylib",
            tweak_c.to_str().unwrap(),
            "-o",
            tweak_dylib.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(status.success(), "clang tweak dylib failed");

    std::fs::write(
        app.join("Info.plist"),
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleIdentifier</key><string>com.example.golden</string>
  <key>CFBundleName</key><string>GoldenApp</string>
  <key>CFBundleExecutable</key><string>GoldenApp</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleVersion</key><string>1</string>
  <key>CFBundleShortVersionString</key><string>1.0</string>
  <key>MinimumOSVersion</key><string>15.0</string>
</dict></plist>"#,
    )
    .unwrap();

    std::fs::write(
        ext.join("Info.plist"),
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleIdentifier</key><string>com.example.golden.ext</string>
  <key>CFBundleName</key><string>GoldenExt</string>
  <key>CFBundleExecutable</key><string>GoldenExt</string>
  <key>CFBundlePackageType</key><string>XPC!</string>
  <key>CFBundleVersion</key><string>1</string>
</dict></plist>"#,
    )
    .unwrap();

    let ipa_path = work_dir.join("GoldenApp.ipa");
    pack_ipa(&src_root, &ipa_path).unwrap();
    (ipa_path, tweak_dylib)
}

#[test]
fn golden_ipa_full_patch_tweak_inject_sign_and_codesign_verify() {
    let work = std::env::temp_dir().join(format!("ql-golden-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).unwrap();

    let (ipa_path, tweak_dylib) = build_synthetic_golden_ipa(&work);

    // 1. Safe unpack + preflight
    let unpacked = work.join("unpacked");
    let app_dir = unpack_ipa_safe(&ipa_path, &unpacked).unwrap();
    let report = analyze_app_bundle(&app_dir, false).unwrap();
    assert!(report.has_arm64);
    assert!(!report.is_encrypted);
    assert_eq!(report.plugins.len(), 1);
    assert_eq!(report.app_ids_required, 2);

    // 2. Patch (§7.4): rename, Bundle ID cascade, File Sharing, custom Info.plist, tweak injection
    let mut overrides = BTreeMap::new();
    overrides.insert(
        "QLCustomFlag".to_owned(),
        serde_json::Value::String("enabled".to_owned()),
    );
    let recipe = PatchRecipe {
        custom_name: Some("GoldenPatched".to_owned()),
        custom_version: Some("2.0".to_owned()),
        custom_bundle_id: Some("com.quantloadly.golden".to_owned()),
        enable_file_sharing: true,
        remove_device_limitations: true,
        support_older_ios: true,
        remove_all_plugins: false,
        remove_plugins: vec![],
        info_plist_overrides: overrides,
        info_plist_removals: vec![],
        inject_tweaks: vec![tweak_dylib],
        ..PatchRecipe::default()
    };
    let notes = apply_patch_recipe(&app_dir, &recipe).unwrap();
    assert!(!notes.is_empty());

    // Verify cascaded Bundle ID on extension
    let post = analyze_app_bundle(&app_dir, false).unwrap();
    assert_eq!(post.bundle_id, "com.quantloadly.golden");
    assert_eq!(post.display_name, "GoldenPatched");
    assert_eq!(post.plugins[0].bundle_id, "com.quantloadly.golden.ext");

    // Verify LC_LOAD_DYLIB injection via otool -L
    let otool = Command::new("otool")
        .args(["-L", app_dir.join("GoldenApp").to_str().unwrap()])
        .output()
        .unwrap();
    let otool_out = String::from_utf8_lossy(&otool.stdout);
    assert!(
        otool_out.contains("@rpath/libgoldentweak.dylib"),
        "expected injected dylib in otool -L, got:\n{otool_out}"
    );

    // 3. Inside-out signing with entitlements via apple-codesign 0.29.0
    let ent = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict><key>get-task-allow</key><true/></dict></plist>"#;
    sign_app_bundle_inside_out(&app_dir, &SigningIdentity::AdHoc, Some(ent), None).unwrap();

    // 4. Verify with macOS codesign --verify --deep --strict
    let verify = Command::new("codesign")
        .args([
            "--verify",
            "--deep",
            "--strict",
            "--verbose=2",
            app_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        verify.status.success(),
        "codesign verify failed:\n{}",
        String::from_utf8_lossy(&verify.stderr)
    );

    // 5. Repack Export IPA
    let exported = work.join("GoldenPatched.ipa");
    pack_ipa(&unpacked, &exported).unwrap();
    assert!(exported.exists());

    let _ = std::fs::remove_dir_all(&work);
}
