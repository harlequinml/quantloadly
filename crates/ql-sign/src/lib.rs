//! Inside-out iOS bundle signer built on `apple-codesign 0.29.0` (ADR-0003).

pub mod provision;

use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};

use apple_codesign::cryptography::{InMemoryPrivateKey, parse_pfx_data};
use apple_codesign::{
    AppleCertificate, CodeSignatureFlags, SettingsScope, SigningSettings, UnifiedSigner,
};
use ql_types::{ErrorCode, QlError, SecretString};
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;
use x509_certificate::CapturedX509Certificate;
use zeroize::Zeroizing;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SigningMode {
    #[default]
    AppleIdSideload,
    NormalInstall,
    AdHocSign,
    Pkcs12,
    ExportIpa,
}

/// Signing identity source for inside-out bundle signing.
pub enum SigningIdentity<'a> {
    /// Local ad-hoc signing (`CS_ADHOC`, requires TrollStore/CoreTrust/jailbreak on device).
    AdHoc,
    /// PKCS#12 (`.p12`) certificate & private key with password (zeroized via `SecretString`).
    Pkcs12 {
        p12_bytes: &'a [u8],
        password: &'a SecretString,
        mobileprovision: Option<&'a [u8]>,
        plugin_profiles: &'a BTreeMap<String, PathBuf>,
    },
    /// Apple Development X.509 DER certificate + PKCS#8 PEM private key + per-bundle provisioning profiles.
    CertificateAndKey {
        cert_der: &'a [u8],
        private_key_pem: &'a SecretString,
        mobileprovision: &'a [u8],
        plugin_profiles: &'a BTreeMap<String, Vec<u8>>,
    },
}

/// Signs an unpacked `.app` bundle strictly **inside-out**:
/// 1. `Frameworks/*.dylib` and nested `.dylib`s
/// 2. `Frameworks/*.framework`
/// 3. `PlugIns/*.appex` and nested `Watch/*.app`
/// 4. Main `.app` bundle (with optional entitlements & embedded `.mobileprovision`)
pub fn sign_app_bundle_inside_out(
    app_dir: &Path,
    identity: &SigningIdentity<'_>,
    entitlements_xml: Option<&str>,
    target_udid: Option<&str>,
) -> Result<Option<chrono::DateTime<chrono::Utc>>, QlError> {
    let mut macho_items = Vec::new();
    let mut bundle_items = Vec::new();
    let mut profile_bundles = Vec::new();
    let mut bundle_main_exes = HashSet::new();
    let mut candidate_files = Vec::new();

    for entry in WalkDir::new(app_dir).min_depth(1) {
        let entry = entry.map_err(|e| signing_error(format!("failed walking app bundle: {e}")))?;
        let path = entry.path();
        if path
            .components()
            .any(|c| matches!(c.as_os_str().to_str(), Some("_CodeSignature" | "SC_Info")))
        {
            continue;
        }
        if entry.file_type().is_dir() {
            match path.extension().and_then(|s| s.to_str()) {
                Some("framework" | "xpc" | "bundle") => {
                    // Resource-only bundles are sealed by their enclosing app.
                    if path.extension().is_some_and(|ext| ext == "bundle")
                        && bundle_main_executable(path).is_none()
                    {
                        continue;
                    }
                    bundle_items.push(path.to_owned());
                    if let Some(exe) = bundle_main_executable(path) {
                        bundle_main_exes.insert(exe);
                    }
                }
                Some("appex" | "app") => {
                    bundle_items.push(path.to_owned());
                    profile_bundles.push(path.to_owned());
                    if let Some(exe) = bundle_main_executable(path) {
                        bundle_main_exes.insert(exe);
                    }
                }
                _ => {}
            }
        } else if entry.file_type().is_file() {
            candidate_files.push(path.to_owned());
        }
    }

    if let Some(exe) = bundle_main_executable(app_dir) {
        bundle_main_exes.insert(exe);
    }

    for path in candidate_files {
        if bundle_main_exes.contains(&path) {
            continue;
        }
        let is_lib_ext = matches!(
            path.extension().and_then(|s| s.to_str()),
            Some("dylib" | "so")
        );
        if is_lib_ext || is_macho_file(&path) {
            macho_items.push(path);
        }
    }

    macho_items.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
    bundle_items.sort_by_key(|p| std::cmp::Reverse(p.components().count()));

    // Resolve every required profile before embedding or signing any bundle. The
    // signing certificate is loaded first so each profile can be checked against it.
    let signing_key = load_signing_key(identity)?;
    let now = chrono::Utc::now();
    if let Some((certificate, key)) = &signing_key {
        ensure_key_matches_certificate(certificate, key)?;
    }
    let profiles = prepare_profiles(
        app_dir,
        &profile_bundles,
        identity,
        entitlements_xml,
        signing_key.as_ref().map(|(certificate, _)| certificate),
        target_udid,
        now,
    )?;
    if !profiles.is_empty() {
        // A device rejects an expired development certificate, so a provisioned
        // build is refused early. Unprovisioned P12 builds keep their old behavior.
        if let Some((certificate, _)) = &signing_key {
            ensure_certificate_current(certificate, now)?;
        }
        ensure_nested_bundle_ids(app_dir, &profile_bundles)?;
    }
    for item in macho_items
        .iter()
        .map(PathBuf::as_path)
        .chain(bundle_items.iter().map(PathBuf::as_path))
        .chain([app_dir])
    {
        let mut settings = SigningSettings::default();
        settings.set_shallow(true);
        settings.set_code_signature_flags(SettingsScope::Main, CodeSignatureFlags::empty());
        if let Some((cert, key)) = &signing_key {
            settings.set_signing_key(key, cert.clone());
            let _ = settings.chain_apple_certificates();
            if settings.set_team_id_from_signing_certificate().is_none()
                && let Some(team) = cert.apple_team_id()
            {
                settings.set_team_id(team);
            }
        }
        let entitlements = if let Some(profile) = profiles.get(item) {
            std::fs::write(item.join("embedded.mobileprovision"), &profile.bytes).map_err(|e| {
                signing_error(format!("failed embedding provisioning profile: {e}"))
            })?;
            profile.entitlements.as_deref()
        } else if item == app_dir {
            entitlements_xml
        } else {
            None
        };
        if let Some(entitlements) = entitlements {
            settings
                .set_entitlements_xml(SettingsScope::Main, entitlements)
                .map_err(map_sign_err)?;
        }
        UnifiedSigner::new(settings)
            .sign_path_in_place(item)
            .map_err(map_sign_err)?;
    }
    Ok(profiles.values().map(|p| p.expires).min())
}

fn bundle_main_executable(bundle_dir: &Path) -> Option<PathBuf> {
    let plist_path = bundle_dir.join("Info.plist");
    let val = plist::Value::from_file(&plist_path).ok()?;
    let exe = val
        .as_dictionary()?
        .get("CFBundleExecutable")?
        .as_string()?
        .trim();
    if exe.is_empty() {
        return None;
    }
    Some(bundle_dir.join(exe))
}

fn is_macho_file(path: &Path) -> bool {
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 4];
    if file.read_exact(&mut magic).is_err() {
        return false;
    }
    matches!(
        u32::from_le_bytes(magic),
        0xfeed_facf | 0xfeed_face | 0xcefa_edfe | 0xcffa_edfe | 0xcafe_babe | 0xbeba_feca
    )
}

struct PreparedProfile<'a> {
    team_id: Option<String>,
    expires: chrono::DateTime<chrono::Utc>,
    bytes: Cow<'a, [u8]>,
    entitlements: Option<String>,
}

/// Rejects a certificate that was not issued for the private key used to sign.
/// `parse_pfx_data` keeps the last certificate bag, so a P12 exported with its
/// issuing chain can otherwise pair an intermediate CA with the leaf key.
fn ensure_key_matches_certificate(
    certificate: &CapturedX509Certificate,
    key: &InMemoryPrivateKey,
) -> Result<(), QlError> {
    use x509_certificate::Sign as _;

    if key.public_key_data().as_ref() == certificate.public_key_data().as_ref() {
        Ok(())
    } else {
        Err(certificate_error(
            "The signing certificate does not match its private key. Export the P12 with only the signing identity.",
        ))
    }
}

fn ensure_certificate_current(
    certificate: &CapturedX509Certificate,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<(), QlError> {
    if certificate.validity_not_before() <= now && now <= certificate.validity_not_after() {
        Ok(())
    } else {
        Err(certificate_error(
            "The signing certificate is expired or not yet valid.",
        ))
    }
}

fn bundle_identifier(bundle: &Path) -> Result<String, QlError> {
    let metadata = plist::Value::from_file(bundle.join("Info.plist"))
        .map_err(|e| profile_error(format!("invalid bundle metadata: {e}")))?;
    metadata
        .as_dictionary()
        .and_then(|dict| dict.get("CFBundleIdentifier"))
        .and_then(plist::Value::as_string)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| profile_error("missing bundle identifier"))
}

/// iOS installs a nested app or extension only under its container's identifier.
fn ensure_nested_bundle_ids(app: &Path, nested: &[PathBuf]) -> Result<(), QlError> {
    let prefix = format!("{}.", bundle_identifier(app)?);
    for bundle in nested {
        if !bundle_identifier(bundle)?.starts_with(&prefix) {
            return Err(profile_error(
                "A nested bundle identifier must start with the main app identifier.",
            ));
        }
    }
    Ok(())
}

fn prepare_profiles<'a>(
    app: &Path,
    nested: &[PathBuf],
    identity: &SigningIdentity<'a>,
    requested: Option<&str>,
    signing_certificate: Option<&CapturedX509Certificate>,
    target_udid: Option<&str>,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<BTreeMap<PathBuf, PreparedProfile<'a>>, QlError> {
    let profiles = collect_profiles(
        app,
        nested,
        identity,
        requested,
        signing_certificate,
        target_udid,
        now,
    )?;
    ensure_single_team(profiles.values().map(|profile| profile.team_id.as_deref()))?;
    Ok(profiles)
}

fn ensure_single_team<'a>(mut teams: impl Iterator<Item = Option<&'a str>>) -> Result<(), QlError> {
    if let Some(first) = teams.next()
        && teams.any(|team| team != first)
    {
        return Err(profile_error(
            "All provisioning profiles must belong to the same Apple Developer team.",
        ));
    }
    Ok(())
}

fn collect_profiles<'a>(
    app: &Path,
    nested: &[PathBuf],
    identity: &SigningIdentity<'a>,
    requested: Option<&str>,
    signing_certificate: Option<&CapturedX509Certificate>,
    target_udid: Option<&str>,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<BTreeMap<PathBuf, PreparedProfile<'a>>, QlError> {
    let mut profiles = BTreeMap::new();
    match identity {
        SigningIdentity::CertificateAndKey {
            mobileprovision,
            plugin_profiles,
            ..
        } => {
            for bundle in nested {
                let relative = bundle.strip_prefix(app).ok().and_then(Path::to_str);
                let name = bundle.file_name().and_then(|v| v.to_str());
                let bytes = relative
                    .and_then(|p| plugin_profiles.get(p))
                    .or_else(|| name.and_then(|p| plugin_profiles.get(p)))
                    .ok_or_else(|| {
                        profile_error("a nested bundle is missing its provisioning profile")
                    })?;
                profiles.insert(
                    bundle.clone(),
                    prepare_profile(
                        bundle,
                        Cow::Borrowed(bytes),
                        None,
                        signing_certificate,
                        target_udid,
                        now,
                    )?,
                );
            }
            profiles.insert(
                app.to_owned(),
                prepare_profile(
                    app,
                    Cow::Borrowed(mobileprovision),
                    requested,
                    signing_certificate,
                    target_udid,
                    now,
                )?,
            );
        }
        SigningIdentity::Pkcs12 {
            mobileprovision: Some(mobileprovision),
            plugin_profiles,
            ..
        } => {
            for bundle in nested {
                let relative = bundle.strip_prefix(app).ok().and_then(Path::to_str);
                let name = bundle.file_name().and_then(|v| v.to_str());
                let path = relative
                    .and_then(|p| plugin_profiles.get(p))
                    .or_else(|| name.and_then(|p| plugin_profiles.get(p)))
                    .cloned()
                    .unwrap_or_else(|| bundle.join("embedded.mobileprovision"));
                if !std::fs::symlink_metadata(&path)
                    .is_ok_and(|info| info.is_file() && info.len() <= 4 * 1024 * 1024)
                {
                    return Err(profile_error(
                        "a nested bundle needs its own embedded provisioning profile",
                    ));
                }
                let bytes = std::fs::read(path).map_err(|e| {
                    profile_error(format!("failed to read nested provisioning profile: {e}"))
                })?;
                profiles.insert(
                    bundle.clone(),
                    prepare_profile(
                        bundle,
                        Cow::Owned(bytes),
                        None,
                        signing_certificate,
                        target_udid,
                        now,
                    )?,
                );
            }
            profiles.insert(
                app.to_owned(),
                prepare_profile(
                    app,
                    Cow::Borrowed(mobileprovision),
                    requested,
                    signing_certificate,
                    target_udid,
                    now,
                )?,
            );
        }
        _ => {}
    }
    Ok(profiles)
}

fn prepare_profile<'a>(
    bundle: &Path,
    bytes: Cow<'a, [u8]>,
    requested: Option<&str>,
    signing_certificate: Option<&CapturedX509Certificate>,
    target_udid: Option<&str>,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<PreparedProfile<'a>, QlError> {
    let profile = provision::parse_verified_mobileprovision(&bytes)?;
    provision::validate_profile_for_signing(
        &profile,
        signing_certificate.map(CapturedX509Certificate::constructed_data),
        signing_certificate
            .and_then(AppleCertificate::apple_team_id)
            .as_deref(),
        target_udid,
        now,
    )?;
    let entitlements = if let Some(entitlements) = profile.entitlements_xml {
        let bundle_id = bundle_identifier(bundle)?;
        Some(provision::derive_entitlements(
            &entitlements,
            requested,
            &bundle_id,
        )?)
    } else if requested.is_some() {
        return Err(profile_error("provisioning profile grants no entitlements"));
    } else {
        None
    };
    Ok(PreparedProfile {
        team_id: profile.team_id,
        expires: profile
            .expiration_date
            .ok_or_else(|| profile_error("Missing profile expiry"))?,
        bytes,
        entitlements,
    })
}

/// Reads the private key from an exported signing identity for Apple ID signing.
pub fn development_key_from_p12(
    p12_bytes: &[u8],
    password: &SecretString,
) -> Result<SecretString, QlError> {
    use pkcs8::{EncodePrivateKey, LineEnding};

    let (_, key) = parse_pfx_data(p12_bytes, password.expose()).map_err(map_sign_err)?;
    let pem = key
        .to_pkcs8_pem(LineEnding::LF)
        .map_err(|error| signing_error(format!("failed to encode .p12 signing key: {error}")))?;
    Ok(SecretString::new(pem.to_string()))
}

fn load_signing_key(
    identity: &SigningIdentity<'_>,
) -> Result<Option<(CapturedX509Certificate, InMemoryPrivateKey)>, QlError> {
    match identity {
        SigningIdentity::AdHoc => Ok(None),
        SigningIdentity::Pkcs12 {
            p12_bytes,
            password,
            ..
        } => load_pkcs12_identity(p12_bytes, password).map(Some),
        SigningIdentity::CertificateAndKey {
            cert_der,
            private_key_pem,
            ..
        } => {
            let cert = CapturedX509Certificate::from_der(*cert_der)
                .map_err(|e| signing_error(format!("invalid X.509 DER certificate: {e}")))?;
            let key_b64 = Zeroizing::new(
                private_key_pem
                    .expose()
                    .lines()
                    .filter(|line| !line.starts_with("-----"))
                    .map(str::trim)
                    .collect::<String>(),
            );
            let raw_key = Zeroizing::new(
                base64::Engine::decode(
                    &base64::engine::general_purpose::STANDARD,
                    key_b64.as_bytes(),
                )
                .map_err(|e| signing_error(format!("invalid private key encoding: {e}")))?,
            );
            let key = InMemoryPrivateKey::from_pkcs8_der(&raw_key).map_err(map_sign_err)?;
            Ok(Some((cert, key)))
        }
    }
}

/// Loads a P12 identity and pairs its key with the certificate it was issued for.
/// `parse_pfx_data` keeps the last certificate bag, which is the issuing CA when
/// the export includes its chain after the leaf.
fn load_pkcs12_identity(
    p12_bytes: &[u8],
    password: &SecretString,
) -> Result<(CapturedX509Certificate, InMemoryPrivateKey), QlError> {
    let (certificate, key) = parse_pfx_data(p12_bytes, password.expose()).map_err(map_sign_err)?;
    if ensure_key_matches_certificate(&certificate, &key).is_ok() {
        return Ok((certificate, key));
    }
    let bags = p12::PFX::parse(p12_bytes)
        .and_then(|pfx| pfx.cert_x509_bags(password.expose()))
        .map_err(|e| certificate_error(format!("failed reading P12 certificates: {e:?}")))?;
    for der in bags {
        let candidate = CapturedX509Certificate::from_der(der)
            .map_err(|e| certificate_error(format!("invalid P12 certificate: {e}")))?;
        if ensure_key_matches_certificate(&candidate, &key).is_ok() {
            return Ok((candidate, key));
        }
    }
    Err(certificate_error(
        "No certificate in the P12 matches its private key.",
    ))
}

fn signing_error(message: impl Into<String>) -> QlError {
    QlError::new(ErrorCode::Internal, message, false)
}

fn profile_error(message: impl Into<String>) -> QlError {
    QlError::new(ErrorCode::SigningProfileInvalid, message, false)
}

fn certificate_error(message: impl Into<String>) -> QlError {
    QlError::new(ErrorCode::SigningCertificateInvalid, message, false)
}

fn map_sign_err(e: apple_codesign::AppleCodesignError) -> QlError {
    QlError::new(
        ErrorCode::Internal,
        format!("apple-codesign error: {e}"),
        false,
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

    struct TestTempDir(PathBuf);

    impl TestTempDir {
        fn new(prefix: &str) -> Self {
            let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "ql-sign-test-{prefix}-{}-{seq}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestTempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn inside_out_signs_nested_machos_and_bundles_shallowly() {
        let dir = TestTempDir::new("shallow");
        let app = dir.path().join("Fixture.app");
        let helper_bundle = app.join("Frameworks/Extra.bundle");
        std::fs::create_dir_all(&helper_bundle).unwrap();

        let src = dir.path().join("main.c");
        std::fs::write(&src, "int main(void) { return 0; }\n").unwrap();
        let dylib_src = dir.path().join("mod.c");
        std::fs::write(&dylib_src, "int mod_fn(void) { return 1; }\n").unwrap();

        let main_bin = app.join("Fixture");
        let helper_bin = app.join("HelperTool");
        let mod_so = helper_bundle.join("Extra.so");

        assert!(
            Command::new("clang")
                .args(["-arch", "arm64", "-mmacosx-version-min=14.0"])
                .arg(&src)
                .arg("-o")
                .arg(&main_bin)
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("clang")
                .args(["-arch", "arm64", "-mmacosx-version-min=14.0"])
                .arg(&src)
                .arg("-o")
                .arg(&helper_bin)
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("clang")
                .args([
                    "-arch",
                    "arm64",
                    "-mmacosx-version-min=14.0",
                    "-shared",
                    "-install_name",
                    "@rpath/Extra.so",
                ])
                .arg(&dylib_src)
                .arg("-o")
                .arg(&mod_so)
                .status()
                .unwrap()
                .success()
        );
        // Pre-sign with restricted flag to ensure re-signing clears stale flags.
        assert!(
            Command::new("codesign")
                .args(["--force", "--sign", "-", "--options", "restrict"])
                .arg(&helper_bin)
                .status()
                .unwrap()
                .success()
        );

        std::fs::write(
            app.join("Info.plist"),
            r#"<plist version="1.0"><dict>
                <key>CFBundleIdentifier</key><string>com.example.fixture</string>
                <key>CFBundleExecutable</key><string>Fixture</string>
                <key>CFBundlePackageType</key><string>APPL</string>
                <key>CFBundleVersion</key><string>1</string>
            </dict></plist>"#,
        )
        .unwrap();
        std::fs::write(
            helper_bundle.join("Info.plist"),
            r#"<plist version="1.0"><dict>
                <key>CFBundleIdentifier</key><string>com.example.fixture.extra</string>
                <key>CFBundlePackageType</key><string>BNDL</string>
                <key>CFBundleVersion</key><string>1</string>
            </dict></plist>"#,
        )
        .unwrap();

        sign_app_bundle_inside_out(&app, &SigningIdentity::AdHoc, None, None).unwrap();

        let verify = Command::new("codesign")
            .args(["--verify", "--deep", "--strict", "--verbose=2"])
            .arg(&app)
            .output()
            .unwrap();
        assert!(
            verify.status.success(),
            "{}",
            String::from_utf8_lossy(&verify.stderr)
        );

        let helper_info = Command::new("codesign")
            .args(["--display", "--verbose=2"])
            .arg(&helper_bin)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&helper_info.stderr);
        assert!(!stderr.contains("flags=0x802(adhoc,restrict)"), "{stderr}");
        assert!(stderr.contains("Signature=adhoc"), "{stderr}");
    }

    fn certificate_for(key: &rcgen::KeyPair, valid_days: i64) -> CapturedX509Certificate {
        let mut params = rcgen::CertificateParams::new(vec!["fixture.test".to_owned()]).unwrap();
        params.not_before = rcgen::date_time_ymd(2020, 1, 1);
        params.not_after = if valid_days < 0 {
            rcgen::date_time_ymd(2021, 1, 1)
        } else {
            rcgen::date_time_ymd(2999, 1, 1)
        };
        let certificate = params.self_signed(key).unwrap();
        CapturedX509Certificate::from_der(certificate.der().as_ref()).unwrap()
    }

    /// apple-codesign loads P-256 but not P-384, which rcgen 0.14.12 made its
    /// default, so the fixtures name the curve.
    fn p256_key() -> rcgen::KeyPair {
        rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap()
    }

    #[test]
    fn signing_certificate_must_match_private_key() {
        let key = p256_key();
        let other = p256_key();
        let certificate = certificate_for(&key, 7);
        let matching = InMemoryPrivateKey::from_pkcs8_der(key.serialize_der()).unwrap();
        let foreign = InMemoryPrivateKey::from_pkcs8_der(other.serialize_der()).unwrap();
        assert!(ensure_key_matches_certificate(&certificate, &matching).is_ok());
        let error = ensure_key_matches_certificate(&certificate, &foreign).unwrap_err();
        assert_eq!(error.code, ErrorCode::SigningCertificateInvalid);
    }

    #[test]
    fn expired_signing_certificate_is_rejected() {
        let key = p256_key();
        let now = chrono::Utc::now();
        assert!(ensure_certificate_current(&certificate_for(&key, 7), now).is_ok());
        let error = ensure_certificate_current(&certificate_for(&key, -1), now).unwrap_err();
        assert_eq!(error.code, ErrorCode::SigningCertificateInvalid);
    }

    #[test]
    fn nested_bundles_must_share_the_container_identifier_and_team() {
        let dir = TestTempDir::new("nested-ids");
        let app = dir.path().join("Fixture.app");
        let plugin = app.join("PlugIns/Widget.appex");
        std::fs::create_dir_all(&plugin).unwrap();
        let write_id = |bundle: &Path, id: &str| {
            std::fs::write(
                bundle.join("Info.plist"),
                format!(
                    r#"<plist version="1.0"><dict><key>CFBundleIdentifier</key><string>{id}</string></dict></plist>"#
                ),
            )
            .unwrap();
        };
        write_id(&app, "com.example.fixture");
        write_id(&plugin, "com.example.fixture.widget");
        assert!(ensure_nested_bundle_ids(&app, std::slice::from_ref(&plugin)).is_ok());
        for foreign in ["com.example.other.widget", "com.example.fixturewidget"] {
            write_id(&plugin, foreign);
            let error = ensure_nested_bundle_ids(&app, std::slice::from_ref(&plugin)).unwrap_err();
            assert_eq!(error.code, ErrorCode::SigningProfileInvalid);
        }

        assert!(ensure_single_team([Some("TEAM"), Some("TEAM")].into_iter()).is_ok());
        assert!(ensure_single_team([Some("TEAM"), Some("OTHER")].into_iter()).is_err());
        assert!(ensure_single_team([Some("TEAM"), None].into_iter()).is_err());
    }

    fn openssl(args: &[&str]) {
        let status = Command::new("/usr/bin/openssl")
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "openssl {args:?}");
    }

    #[test]
    fn rsa_p12_identity_matches_and_a_trailing_chain_certificate_is_detected() {
        let dir = TestTempDir::new("p12-chain");
        let path = |name: &str| dir.path().join(name).display().to_string();
        let (ca_key, ca_crt) = (path("ca.key"), path("ca.pem"));
        let (key, csr, crt) = (path("leaf.key"), path("leaf.csr"), path("leaf.pem"));
        openssl(&[
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-days",
            "2",
            "-subj",
            "/CN=Fixture CA",
            "-keyout",
            &ca_key,
            "-out",
            &ca_crt,
        ]);
        openssl(&[
            "req",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-subj",
            "/CN=Fixture Leaf/OU=TEAMFIXTURE",
            "-keyout",
            &key,
            "-out",
            &csr,
        ]);
        openssl(&[
            "x509",
            "-req",
            "-in",
            &csr,
            "-CA",
            &ca_crt,
            "-CAkey",
            &ca_key,
            "-CAcreateserial",
            "-days",
            "2",
            "-out",
            &crt,
        ]);
        let export = |out: &str, chain: bool| {
            let mut args = vec![
                "pkcs12",
                "-export",
                "-keypbe",
                "PBE-SHA1-3DES",
                "-certpbe",
                "PBE-SHA1-3DES",
                "-macalg",
                "sha1",
                "-passout",
                "pass:secret",
                "-in",
                &crt,
                "-inkey",
                &key,
                "-out",
                out,
            ];
            if chain {
                args.extend(["-certfile", &ca_crt]);
            }
            openssl(&args);
            std::fs::read(out).unwrap()
        };
        let single = export(&path("single.p12"), false);
        let (certificate, private_key) = parse_pfx_data(&single, "secret").unwrap();
        ensure_key_matches_certificate(&certificate, &private_key).unwrap();

        // OpenSSL writes the leaf before the chain; apple-codesign keeps the last bag.
        let chained = export(&path("chained.p12"), true);
        let (certificate, private_key) = parse_pfx_data(&chained, "secret").unwrap();
        assert_eq!(
            certificate.subject_common_name().as_deref(),
            Some("Fixture CA")
        );
        let error = ensure_key_matches_certificate(&certificate, &private_key).unwrap_err();
        assert_eq!(error.code, ErrorCode::SigningCertificateInvalid);

        let password = SecretString::new("secret".to_owned());
        let (certificate, private_key) = load_pkcs12_identity(&chained, &password).unwrap();
        assert_eq!(
            certificate.subject_common_name().as_deref(),
            Some("Fixture Leaf")
        );
        ensure_key_matches_certificate(&certificate, &private_key).unwrap();
        assert!(load_pkcs12_identity(&chained, &SecretString::new("wrong".to_owned())).is_err());
    }

    #[test]
    fn extracts_pkcs8_pem_key_from_p12() {
        let dir = TestTempDir::new("p12");
        let key = dir.path().join("key.pem");
        let crt = dir.path().join("crt.pem");
        let p12 = dir.path().join("id.p12");
        assert!(
            Command::new("/usr/bin/openssl")
                .args([
                    "req",
                    "-x509",
                    "-newkey",
                    "rsa:2048",
                    "-nodes",
                    "-days",
                    "2",
                    "-subj",
                    "/CN=Test Key",
                    "-out",
                ])
                .arg(&crt)
                .arg("-keyout")
                .arg(&key)
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("/usr/bin/openssl")
                .args([
                    "pkcs12",
                    "-export",
                    "-keypbe",
                    "PBE-SHA1-3DES",
                    "-certpbe",
                    "PBE-SHA1-3DES",
                    "-macalg",
                    "sha1",
                    "-passout",
                    "pass:secret",
                    "-in",
                ])
                .arg(&crt)
                .arg("-inkey")
                .arg(&key)
                .arg("-out")
                .arg(&p12)
                .status()
                .unwrap()
                .success()
        );
        let bytes = std::fs::read(&p12).unwrap();
        let extracted =
            development_key_from_p12(&bytes, &SecretString::new("secret".into())).unwrap();
        assert!(extracted.expose().contains("BEGIN PRIVATE KEY"));
        assert!(development_key_from_p12(&bytes, &SecretString::new("wrong".into())).is_err());
    }
}
