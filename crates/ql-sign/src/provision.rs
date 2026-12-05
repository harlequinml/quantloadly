//! Provisioning profile (`.mobileprovision`) CMS XML plist parser.

use chrono::{DateTime, Utc};
use cryptographic_message_syntax::SignedData;
use plist::Value;
use ql_types::{ErrorCode, QlError};
use serde::{Deserialize, Serialize};
use x509_certificate::{CapturedX509Certificate, KeyAlgorithm, SignatureAlgorithm};

use crate::profile_error;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvisioningProfile {
    pub uuid: String,
    pub name: String,
    pub team_id: Option<String>,
    pub expiration_date: Option<DateTime<Utc>>,
    pub provisioned_devices: Vec<String>,
    pub developer_certificates: Vec<Vec<u8>>,
    pub entitlements_xml: Option<String>,
}

/// Extracts and parses the XML plist embedded inside a DER/CMS `.mobileprovision`
/// file. This does not authenticate the envelope; signing uses
/// [`parse_verified_mobileprovision`].
pub fn parse_mobileprovision(bytes: &[u8]) -> Result<ProvisioningProfile, QlError> {
    let start_marker = b"<?xml";
    let end_marker = b"</plist>";

    let start = bytes
        .windows(start_marker.len())
        .position(|w| w == start_marker)
        .ok_or_else(|| {
            QlError::new(
                ErrorCode::IpaInvalidPlist,
                "mobileprovision missing embedded XML plist",
                false,
            )
        })?;
    let end_rel = bytes[start..]
        .windows(end_marker.len())
        .position(|w| w == end_marker)
        .ok_or_else(|| {
            QlError::new(
                ErrorCode::IpaInvalidPlist,
                "mobileprovision missing </plist> terminator",
                false,
            )
        })?;
    let xml_slice = &bytes[start..start + end_rel + end_marker.len()];
    parse_profile_xml(xml_slice)
}

#[derive(Clone)]
struct EmbeddedCertificate {
    certificate: x509_certificate::rfc5280::Certificate,
    public_key: Vec<u8>,
    key_algorithm: Option<KeyAlgorithm>,
    tbs_raw: Vec<u8>,
    signature: Vec<u8>,
    signature_algorithm: SignatureAlgorithm,
}

impl EmbeddedCertificate {
    fn subject(&self) -> &x509_certificate::rfc3280::Name {
        &self.certificate.tbs_certificate.subject
    }

    fn public_key(&self) -> &[u8] {
        &self.public_key
    }

    fn key_algorithm(&self) -> Option<KeyAlgorithm> {
        self.key_algorithm
    }

    fn valid_at(&self, now: DateTime<Utc>) -> bool {
        let validity = &self.certificate.tbs_certificate.validity;
        let not_before: DateTime<Utc> = validity.not_before.clone().into();
        let not_after: DateTime<Utc> = validity.not_after.clone().into();
        not_before <= now && now <= not_after
    }
}

fn parse_embedded_certificates(bytes: &[u8]) -> Result<Vec<EmbeddedCertificate>, QlError> {
    use cryptographic_message_syntax::asn1::rfc5652::{
        CertificateChoices, SignedData as Asn1SignedData,
    };

    let raw = Asn1SignedData::decode_ber(bytes)
        .map_err(|e| profile_error(format!("mobileprovision CMS envelope is invalid: {e}")))?;
    let Some(certificates) = raw.certificates else {
        return Ok(Vec::new());
    };
    let mut out = Vec::with_capacity(certificates.len());
    for choice in certificates.iter() {
        let CertificateChoices::Certificate(certificate) = choice else {
            continue;
        };
        let certificate = (**certificate).clone();
        let public_key = certificate
            .tbs_certificate
            .subject_public_key_info
            .subject_public_key
            .octet_bytes()
            .to_vec();
        let key_algorithm = KeyAlgorithm::try_from(
            &certificate
                .tbs_certificate
                .subject_public_key_info
                .algorithm,
        )
        .ok();
        let tbs_raw = certificate
            .tbs_certificate
            .raw_data
            .clone()
            .ok_or_else(|| profile_error("profile certificate has no signed bytes"))?;
        let signature_algorithm = SignatureAlgorithm::try_from(&certificate.signature_algorithm)
            .map_err(|e| {
                profile_error(format!("unsupported profile certificate signature: {e}"))
            })?;
        out.push(EmbeddedCertificate {
            signature: certificate.signature.octet_bytes().to_vec(),
            certificate,
            public_key,
            key_algorithm,
            tbs_raw,
            signature_algorithm,
        });
    }
    Ok(out)
}

fn verify_with_public_key(
    public_key: &[u8],
    key_algorithm: KeyAlgorithm,
    child: &EmbeddedCertificate,
) -> bool {
    use ring::signature::UnparsedPublicKey;

    let Ok(verification) = child
        .signature_algorithm
        .resolve_verification_algorithm(key_algorithm)
    else {
        return false;
    };
    UnparsedPublicKey::new(verification, public_key)
        .verify(&child.tbs_raw, &child.signature)
        .is_ok()
}

fn certificate_issued_by(
    issuer_public_key: &[u8],
    issuer_key_algorithm: KeyAlgorithm,
    child: &EmbeddedCertificate,
) -> bool {
    verify_with_public_key(issuer_public_key, issuer_key_algorithm, child)
}

fn same_certificate(anchor: &CapturedX509Certificate, certificate: &EmbeddedCertificate) -> bool {
    anchor.subject_name() == certificate.subject()
        && anchor.public_key_data().as_ref() == certificate.public_key()
}

fn chain_reaches_trusted_certificate(
    embedded: &[EmbeddedCertificate],
    start: usize,
    anchors: &[CapturedX509Certificate],
    now: DateTime<Utc>,
) -> bool {
    let mut current = start;
    for _ in 0..8 {
        let certificate = &embedded[current];
        if !certificate.valid_at(now) {
            return false;
        }
        if anchors
            .iter()
            .any(|anchor| same_certificate(anchor, certificate))
        {
            return true;
        }
        if let Some(next) = (0..embedded.len())
            .filter(|index| *index != current)
            .find(|index| {
                let issuer = &embedded[*index];
                issuer.key_algorithm().is_some_and(|algorithm| {
                    certificate_issued_by(issuer.public_key(), algorithm, certificate)
                })
            })
        {
            current = next;
            continue;
        }
        return anchors.iter().any(|anchor| {
            anchor.key_algorithm().is_some_and(|algorithm| {
                certificate_issued_by(anchor.public_key_data().as_ref(), algorithm, certificate)
            })
        });
    }
    false
}

/// Authenticates the CMS envelope against Apple's trusted signing certificates,
/// then parses its signed content.
pub fn parse_verified_mobileprovision(bytes: &[u8]) -> Result<ProvisioningProfile, QlError> {
    let anchors: Vec<CapturedX509Certificate> = apple_codesign::KnownCertificate::all_roots()
        .iter()
        .map(|certificate| (*certificate).clone())
        .collect();
    parse_verified_mobileprovision_with_trust(bytes, &anchors)
}

fn parse_verified_mobileprovision_with_trust(
    bytes: &[u8],
    anchors: &[CapturedX509Certificate],
) -> Result<ProvisioningProfile, QlError> {
    let signed = SignedData::parse_ber(bytes)
        .map_err(|e| profile_error(format!("mobileprovision CMS envelope is invalid: {e}")))?;
    let content = signed
        .signed_content()
        .ok_or_else(|| profile_error("mobileprovision CMS envelope carries no signed content"))?;
    let embedded = parse_embedded_certificates(bytes)?;
    let mut signer_indexes = Vec::new();
    let mut signers = signed.signers().peekable();
    if signers.peek().is_none() {
        return Err(profile_error("mobileprovision CMS envelope has no signers"));
    }
    for signer in signers {
        signer
            .verify_message_digest_with_signed_data(&signed)
            .map_err(|e| profile_error(format!("mobileprovision digest is invalid: {e}")))?;
        signer
            .verify_signature_with_signed_data(&signed)
            .map_err(|e| profile_error(format!("mobileprovision signature is invalid: {e}")))?;
        let (issuer, serial) = signer
            .certificate_issuer_and_serial()
            .ok_or_else(|| profile_error("mobileprovision signer has no certificate identity"))?;
        let index = embedded
            .iter()
            .position(|certificate| {
                certificate.certificate.tbs_certificate.issuer == *issuer
                    && certificate.certificate.tbs_certificate.serial_number == *serial
            })
            .ok_or_else(|| profile_error("mobileprovision signer certificate is not embedded"))?;
        signer_indexes.push(index);
    }

    let now = Utc::now();
    for index in signer_indexes {
        if !chain_reaches_trusted_certificate(&embedded, index, anchors, now) {
            return Err(profile_error(
                "mobileprovision signer does not chain to a trusted Apple root",
            ));
        }
    }

    let profile = parse_profile_xml(content)?;
    if profile.expiration_date.is_none() {
        return Err(profile_error(
            "provisioning profile is missing an expiration date",
        ));
    }
    Ok(profile)
}

pub(crate) fn validate_profile_for_signing(
    profile: &ProvisioningProfile,
    signing_certificate_der: Option<&[u8]>,
    target_udid: Option<&str>,
    now: DateTime<Utc>,
) -> Result<(), QlError> {
    let expiration = profile
        .expiration_date
        .ok_or_else(|| profile_error("provisioning profile has no expiration date"))?;
    if expiration <= now {
        return Err(profile_error("provisioning profile has expired"));
    }
    if let Some(udid) = target_udid
        && !profile.provisioned_devices.is_empty()
        && !profile
            .provisioned_devices
            .iter()
            .any(|device| device.eq_ignore_ascii_case(udid))
    {
        return Err(profile_error(
            "provisioning profile does not include the target device",
        ));
    }
    if let Some(certificate) = signing_certificate_der
        && !profile
            .developer_certificates
            .iter()
            .any(|der| der.as_slice() == certificate)
    {
        return Err(profile_error(
            "provisioning profile is not issued for the signing certificate",
        ));
    }
    Ok(())
}

fn parse_profile_xml(xml_slice: &[u8]) -> Result<ProvisioningProfile, QlError> {
    let val: Value = plist::from_bytes(xml_slice).map_err(|e| {
        QlError::new(
            ErrorCode::IpaInvalidPlist,
            format!("failed parsing mobileprovision plist: {e}"),
            false,
        )
    })?;
    let dict = val.as_dictionary().ok_or_else(|| {
        QlError::new(
            ErrorCode::IpaInvalidPlist,
            "mobileprovision root is not a dictionary",
            false,
        )
    })?;

    let uuid = dict
        .get("UUID")
        .and_then(Value::as_string)
        .filter(|id| !id.trim().is_empty())
        .ok_or_else(|| crate::profile_error("mobileprovision is missing UUID"))?
        .to_owned();
    let name = dict
        .get("Name")
        .and_then(Value::as_string)
        .unwrap_or("")
        .to_owned();
    let team_id = dict
        .get("TeamIdentifier")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(Value::as_string)
        .map(str::to_owned);
    let expiration_date = dict
        .get("ExpirationDate")
        .and_then(Value::as_date)
        .map(|d| DateTime::<Utc>::from(std::time::SystemTime::from(d)));
    let provisioned_devices = dict
        .get("ProvisionedDevices")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_string)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let developer_certificates = dict
        .get("DeveloperCertificates")
        .and_then(Value::as_array)
        .map(|certs| {
            certs
                .iter()
                .filter_map(Value::as_data)
                .map(<[u8]>::to_vec)
                .collect()
        })
        .unwrap_or_default();

    let entitlements_xml = dict.get("Entitlements").and_then(|ent| {
        let mut buf = Vec::new();
        plist::to_writer_xml(&mut buf, ent).ok()?;
        String::from_utf8(buf).ok()
    });

    Ok(ProvisioningProfile {
        uuid,
        name,
        team_id,
        expiration_date,
        provisioned_devices,
        developer_certificates,
        entitlements_xml,
    })
}

pub(super) fn derive_entitlements(
    profile_xml: &str,
    requested_xml: Option<&str>,
    bundle_id: &str,
) -> Result<String, QlError> {
    const APP_ID: &str = "application-identifier";
    const TEAM_ID: &str = "com.apple.developer.team-identifier";

    let parse = |xml: &str| {
        plist::from_bytes::<plist::Dictionary>(xml.as_bytes())
            .map_err(|_| crate::profile_error("entitlements must be a valid plist dictionary"))
    };
    let mut entitlements = parse(profile_xml)?;
    if let Some(grant) = entitlements.get(APP_ID).and_then(Value::as_string) {
        let (prefix, _) = grant
            .split_once('.')
            .ok_or_else(|| crate::profile_error("invalid profile application identifier"))?;
        let application_id = format!("{prefix}.{bundle_id}");
        if !permits_string(grant, &application_id) {
            return Err(crate::profile_error(
                "profile does not match the bundle identifier",
            ));
        }
        let wildcard = format!("{prefix}.*");
        entitlements.insert(APP_ID.to_owned(), Value::String(application_id.clone()));
        if let Some(groups) = entitlements
            .get_mut("keychain-access-groups")
            .and_then(Value::as_array_mut)
        {
            for group in groups {
                if group.as_string() == Some(wildcard.as_str()) {
                    *group = Value::String(application_id.clone());
                }
            }
        }
    } else {
        return Err(crate::profile_error(
            "profile is missing an application identifier",
        ));
    }

    if let Some(xml) = requested_xml {
        for (key, value) in parse(xml)? {
            let allowed = entitlements
                .get(&key)
                .is_some_and(|grant| match key.as_str() {
                    APP_ID | TEAM_ID => grant == &value,
                    _ => permits_value(grant, &value),
                });
            if !allowed {
                return Err(crate::profile_error(format!(
                    "profile does not grant requested entitlement {key}"
                )));
            }
            entitlements.insert(key, value);
        }
    }

    let mut xml = Vec::new();
    plist::to_writer_xml(&mut xml, &entitlements)
        .map_err(|_| crate::profile_error("cannot encode entitlements"))?;
    String::from_utf8(xml).map_err(|_| crate::profile_error("cannot encode entitlements"))
}

fn permits_string(grant: &str, value: &str) -> bool {
    grant == value
        || grant
            .strip_suffix('*')
            .is_some_and(|prefix| value.starts_with(prefix))
}

fn permits_value(grant: &Value, requested: &Value) -> bool {
    match (grant, requested) {
        (Value::String(grant), Value::String(value)) => {
            permits_string(grant, value) && !value.contains('*')
        }
        (Value::Array(grants), Value::Array(values)) => values
            .iter()
            .all(|value| grants.iter().any(|grant| permits_value(grant, value))),
        (Value::Dictionary(grants), Value::Dictionary(values)) => {
            values.iter().all(|(key, value)| {
                grants
                    .get(key)
                    .is_some_and(|grant| permits_value(grant, value))
            })
        }
        _ => grant == requested,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn parses_embedded_xml_plist_inside_cms_wrapper() {
        let mut raw = b"\x30\x82\x01\x00FAKE_CMS_HEADER".to_vec();
        raw.extend_from_slice(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>UUID</key><string>11111111-2222-3333-4444-555555555555</string>
  <key>Name</key><string>iOS Team Provisioning Profile</string>
  <key>TeamIdentifier</key><array><string>TEAM999999</string></array>
  <key>ProvisionedDevices</key><array><string>00008130-001234567890001E</string></array>
  <key>Entitlements</key><dict><key>get-task-allow</key><true/></dict>
</dict></plist>FAKE_CMS_FOOTER"#,
        );

        let prof = parse_mobileprovision(&raw).unwrap();
        assert_eq!(prof.uuid, "11111111-2222-3333-4444-555555555555");
        assert_eq!(prof.team_id.as_deref(), Some("TEAM999999"));
        assert_eq!(prof.provisioned_devices.len(), 1);
        assert!(prof.entitlements_xml.unwrap().contains("get-task-allow"));
    }
    #[test]
    fn profile_identity_survives_custom_entitlements() {
        let profile = "<plist><dict><key>application-identifier</key><string>TEAM.*</string><key>get-task-allow</key><true/></dict></plist>";
        let custom = "<plist><dict><key>get-task-allow</key><true/></dict></plist>";
        let output = derive_entitlements(profile, Some(custom), "com.example.app").unwrap();
        assert!(output.contains("TEAM.com.example.app"));
        let wrong = "<plist><dict><key>application-identifier</key><string>OTHER.com.example.app</string></dict></plist>";
        assert!(derive_entitlements(profile, Some(wrong), "com.example.app").is_err());
        let excess = "<plist><dict><key>ungranted</key><true/></dict></plist>";
        assert!(derive_entitlements(profile, Some(excess), "com.example.app").is_err());
    }

    #[test]
    fn profile_requires_a_nonempty_uuid() {
        let raw = br#"<?xml version="1.0"?><plist version="1.0"><dict><key>Name</key><string>fixture</string></dict></plist>"#;
        assert_eq!(
            parse_mobileprovision(raw).unwrap_err().code,
            ErrorCode::IpaInvalidPlist
        );
    }

    #[test]
    fn requested_nested_entitlements_can_narrow_but_cannot_widen_profile_grants() {
        let profile = r#"<plist><dict>
            <key>application-identifier</key><string>TEAM.com.example.*</string>
            <key>fixture</key><dict>
                <key>domains</key><array><string>example.*</string></array>
                <key>enabled</key><true/>
            </dict>
        </dict></plist>"#;
        let custom = |domain| {
            format!(
                r#"<plist><dict><key>fixture</key><dict>
                <key>domains</key><array><string>{domain}</string></array>
            </dict></dict></plist>"#
            )
        };
        let narrowed = custom("example.unit");
        let xml = derive_entitlements(profile, Some(&narrowed), "com.example.fixture").unwrap();
        let result: plist::Dictionary = plist::from_bytes(xml.as_bytes()).unwrap();
        assert_eq!(
            result["application-identifier"].as_string(),
            Some("TEAM.com.example.fixture")
        );
        let fixture = result["fixture"].as_dictionary().unwrap();
        assert_eq!(
            fixture["domains"].as_array().unwrap()[0].as_string(),
            Some("example.unit")
        );
        assert!(!fixture.contains_key("enabled"));
        for forbidden in ["example.*", "unrelated.example"] {
            let error =
                derive_entitlements(profile, Some(&custom(forbidden)), "com.example.fixture")
                    .unwrap_err();
            assert!(
                error
                    .message
                    .contains("does not grant requested entitlement fixture")
            );
        }
        assert!(derive_entitlements(profile, None, "com.examples.fixture").is_err());
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod verified_tests {
    use super::*;
    use base64::Engine;
    use cryptographic_message_syntax::{SignedDataBuilder, SignerBuilder};
    use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair};

    fn signed_profile_fixture() -> (Vec<u8>, CapturedX509Certificate, CapturedX509Certificate) {
        let mut root_params = CertificateParams::default();
        root_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        root_params
            .distinguished_name
            .push(DnType::CommonName, "Quantloadly Test Root");
        let root_key = KeyPair::generate().unwrap();
        let root = root_params.self_signed(&root_key).unwrap();
        let root_issuer = Issuer::from_params(&root_params, &root_key);

        let mut leaf_params = CertificateParams::default();
        leaf_params
            .distinguished_name
            .push(DnType::CommonName, "Quantloadly Test Signer");
        let leaf_key = KeyPair::generate().unwrap();
        let leaf = leaf_params.signed_by(&leaf_key, &root_issuer).unwrap();

        let root_certificate = CapturedX509Certificate::from_der(root.der().as_ref()).unwrap();
        let leaf_certificate = CapturedX509Certificate::from_der(leaf.der().as_ref()).unwrap();
        let expiration = (Utc::now() + chrono::Duration::days(7))
            .format("%Y-%m-%dT%H:%M:%SZ")
            .to_string();
        let leaf_b64 = base64::engine::general_purpose::STANDARD.encode(leaf.der().as_ref());
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>UUID</key><string>11111111-2222-3333-4444-555555555555</string>
  <key>Name</key><string>Quantloadly test profile</string>
  <key>TeamIdentifier</key><array><string>TEAMFIXTURE</string></array>
  <key>ExpirationDate</key><date>{expiration}</date>
  <key>ProvisionedDevices</key><array><string>00008130-001234567890001E</string></array>
  <key>DeveloperCertificates</key><array><data>{leaf_b64}</data></array>
  <key>Entitlements</key><dict>
    <key>application-identifier</key><string>TEAMFIXTURE.com.example.fixture</string>
    <key>get-task-allow</key><true/>
  </dict>
</dict></plist>"#
        );
        let signing_key =
            x509_certificate::InMemorySigningKeyPair::from_pkcs8_der(leaf_key.serialize_der())
                .unwrap();
        let cms = SignedDataBuilder::default()
            .content_inline(xml.into_bytes())
            .certificate(leaf_certificate.clone())
            .certificate(root_certificate.clone())
            .signer(SignerBuilder::new(&signing_key, leaf_certificate.clone()))
            .build_der()
            .unwrap();
        (cms, leaf_certificate, root_certificate)
    }

    fn embedded_from_der(der: &[u8]) -> EmbeddedCertificate {
        let parsed = x509_certificate::X509Certificate::from_der(der).unwrap();
        let certificate: x509_certificate::rfc5280::Certificate = parsed.as_ref().clone();
        let public_key = certificate
            .tbs_certificate
            .subject_public_key_info
            .subject_public_key
            .octet_bytes()
            .to_vec();
        let key_algorithm = KeyAlgorithm::try_from(
            &certificate
                .tbs_certificate
                .subject_public_key_info
                .algorithm,
        )
        .ok();
        let tbs_raw = certificate.tbs_certificate.raw_data.clone().unwrap();
        let signature_algorithm =
            SignatureAlgorithm::try_from(&certificate.signature_algorithm).unwrap();
        EmbeddedCertificate {
            signature: certificate.signature.octet_bytes().to_vec(),
            certificate,
            public_key,
            key_algorithm,
            tbs_raw,
            signature_algorithm,
        }
    }

    #[test]
    fn certificate_chain_requires_an_anchor_and_valid_signatures() {
        let mut root_params = CertificateParams::default();
        root_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let root_key = KeyPair::generate().unwrap();
        let root = root_params.self_signed(&root_key).unwrap();
        let root_issuer = Issuer::from_params(&root_params, &root_key);
        let leaf_key = KeyPair::generate().unwrap();
        let leaf = CertificateParams::default()
            .signed_by(&leaf_key, &root_issuer)
            .unwrap();

        let leaf_embedded = embedded_from_der(leaf.der().as_ref());
        let root_embedded = embedded_from_der(root.der().as_ref());
        let anchor = CapturedX509Certificate::from_der(root.der().as_ref()).unwrap();
        let chain = [leaf_embedded, root_embedded];
        assert!(chain_reaches_trusted_certificate(
            &chain,
            0,
            std::slice::from_ref(&anchor),
            Utc::now()
        ));
        assert!(!chain_reaches_trusted_certificate(
            &chain,
            0,
            &[],
            Utc::now()
        ));
    }

    #[test]
    fn profile_eligibility_checks_expiry_device_and_certificate() {
        let now = Utc::now();
        let profile = ProvisioningProfile {
            uuid: "fixture".to_owned(),
            name: "fixture".to_owned(),
            team_id: Some("TEAM".to_owned()),
            expiration_date: Some(now + chrono::Duration::days(1)),
            provisioned_devices: vec!["00008130-001234567890001E".to_owned()],
            developer_certificates: vec![b"certificate".to_vec()],
            entitlements_xml: None,
        };
        assert!(
            validate_profile_for_signing(
                &profile,
                Some(b"certificate"),
                Some("00008130-001234567890001e"),
                now
            )
            .is_ok()
        );
        assert!(
            validate_profile_for_signing(
                &profile,
                Some(b"other"),
                Some("00008130-001234567890001E"),
                now
            )
            .is_err()
        );
        assert!(
            validate_profile_for_signing(
                &profile,
                Some(b"certificate"),
                Some("00008130-9999999999999999"),
                now
            )
            .is_err()
        );
        let mut expired = profile.clone();
        expired.expiration_date = Some(now - chrono::Duration::seconds(1));
        assert!(validate_profile_for_signing(&expired, None, None, now).is_err());
        expired.expiration_date = None;
        assert!(validate_profile_for_signing(&expired, None, None, now).is_err());
    }

    #[test]
    fn verified_profile_requires_a_trusted_anchor_and_intact_content() {
        let (cms, signer, _root) = signed_profile_fixture();
        let profile =
            parse_verified_mobileprovision_with_trust(&cms, std::slice::from_ref(&signer)).unwrap();
        assert_eq!(profile.team_id.as_deref(), Some("TEAMFIXTURE"));
        assert!(profile.expiration_date.is_some());
        assert_eq!(profile.developer_certificates.len(), 1);
        assert!(profile.provisioned_devices.len() == 1);
        assert!(profile.entitlements_xml.unwrap().contains("get-task-allow"));

        assert!(parse_verified_mobileprovision_with_trust(&cms, &[]).is_err());

        let mut tampered = cms;
        let content = b"TEAMFIXTURE.com.example.fixture";
        let position = tampered
            .windows(content.len())
            .position(|window| window == content)
            .unwrap();
        tampered[position] = b'X';
        assert!(parse_verified_mobileprovision_with_trust(&tampered, &[signer]).is_err());
    }
}
