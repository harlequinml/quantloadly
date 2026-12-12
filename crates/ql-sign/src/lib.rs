//! Inside-out iOS bundle signer built on `apple-codesign 0.29.0` (ADR-0003).

pub mod provision;

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use apple_codesign::cryptography::{InMemoryPrivateKey, parse_pfx_data};
use apple_codesign::{SettingsScope, SigningSettings, UnifiedSigner};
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
    let mut items = Vec::new();
    let mut profile_bundles = Vec::new();
    for entry in WalkDir::new(app_dir).min_depth(1) {
        let entry = entry.map_err(|e| signing_error(format!("failed walking app bundle: {e}")))?;
        let path = entry.path();
        match path.extension().and_then(|s| s.to_str()) {
            Some("dylib") if entry.file_type().is_file() => items.push(path.to_owned()),
            Some("framework" | "xpc") if entry.file_type().is_dir() => items.push(path.to_owned()),
            Some("appex" | "app") if entry.file_type().is_dir() => {
                items.push(path.to_owned());
                profile_bundles.push(path.to_owned());
            }
            _ => {}
        }
    }
    items.sort_by_key(|p| std::cmp::Reverse(p.components().count()));

    // Resolve every required profile before embedding or signing any bundle. The
    // signing certificate is loaded first so each profile can be checked against it.
    let signing_key = load_signing_key(identity)?;
    let profiles = prepare_profiles(
        app_dir,
        &profile_bundles,
        identity,
        entitlements_xml,
        signing_key.as_ref().map(|(certificate, _)| certificate),
        target_udid,
    )?;
    for item in items.iter().map(PathBuf::as_path).chain([app_dir]) {
        let mut settings = SigningSettings::default();
        if let Some((cert, key)) = &signing_key {
            settings.set_signing_key(key, cert.clone());
            let _ = settings.chain_apple_certificates();
            let _ = settings.set_team_id_from_signing_certificate();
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

struct PreparedProfile<'a> {
    expires: chrono::DateTime<chrono::Utc>,
    bytes: Cow<'a, [u8]>,
    entitlements: Option<String>,
}

fn prepare_profiles<'a>(
    app: &Path,
    nested: &[PathBuf],
    identity: &SigningIdentity<'a>,
    requested: Option<&str>,
    signing_certificate: Option<&CapturedX509Certificate>,
    target_udid: Option<&str>,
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
                )?,
            );
        }
        SigningIdentity::Pkcs12 {
            mobileprovision: Some(mobileprovision),
            plugin_profiles,
            ..
        } => {
            for bundle in nested {
                let path = bundle
                    .strip_prefix(app)
                    .ok()
                    .and_then(Path::to_str)
                    .and_then(|name| plugin_profiles.get(name))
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
) -> Result<PreparedProfile<'a>, QlError> {
    let profile = provision::parse_verified_mobileprovision(&bytes)?;
    provision::validate_profile_for_signing(
        &profile,
        signing_certificate.map(CapturedX509Certificate::constructed_data),
        target_udid,
        chrono::Utc::now(),
    )?;
    let entitlements = if let Some(entitlements) = profile.entitlements_xml {
        let metadata = plist::Value::from_file(bundle.join("Info.plist"))
            .map_err(|e| profile_error(format!("invalid bundle metadata: {e}")))?;
        let bundle_id = metadata
            .as_dictionary()
            .and_then(|dict| dict.get("CFBundleIdentifier"))
            .and_then(plist::Value::as_string)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| profile_error("missing bundle identifier"))?;
        Some(provision::derive_entitlements(
            &entitlements,
            requested,
            bundle_id,
        )?)
    } else if requested.is_some() {
        return Err(profile_error("provisioning profile grants no entitlements"));
    } else {
        None
    };
    Ok(PreparedProfile {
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
        } => parse_pfx_data(p12_bytes, password.expose())
            .map(Some)
            .map_err(map_sign_err),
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

fn signing_error(message: impl Into<String>) -> QlError {
    QlError::new(ErrorCode::Internal, message, false)
}

fn profile_error(message: impl Into<String>) -> QlError {
    QlError::new(ErrorCode::IpaInvalidPlist, message, false)
}

fn map_sign_err(e: apple_codesign::AppleCodesignError) -> QlError {
    QlError::new(
        ErrorCode::Internal,
        format!("apple-codesign error: {e}"),
        false,
    )
}
