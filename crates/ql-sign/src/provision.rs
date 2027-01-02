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
    #[serde(default)]
    pub provisions_all_devices: bool,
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

#[derive(Clone, Copy, Debug)]
struct BasicConstraintsExt {
    is_ca: bool,
    path_len: Option<usize>,
}

#[derive(Clone)]
struct EmbeddedCertificate {
    certificate: x509_certificate::rfc5280::Certificate,
    public_key: Vec<u8>,
    key_algorithm: Option<KeyAlgorithm>,
    tbs_raw: Vec<u8>,
    signature: Vec<u8>,
    signature_algorithm: SignatureAlgorithm,
    basic_constraints: Option<BasicConstraintsExt>,
    key_usage: Option<u8>,
}

impl EmbeddedCertificate {
    fn issuer(&self) -> &x509_certificate::rfc3280::Name {
        &self.certificate.tbs_certificate.issuer
    }

    fn subject(&self) -> &x509_certificate::rfc3280::Name {
        &self.certificate.tbs_certificate.subject
    }

    fn is_self_issued(&self) -> bool {
        self.issuer() == self.subject()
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

    fn can_issue_ca(&self, non_self_issued_intermediates_below: usize) -> bool {
        let Some(bc) = self.basic_constraints else {
            return false;
        };
        if !bc.is_ca {
            return false;
        }
        if let Some(max_len) = bc.path_len
            && non_self_issued_intermediates_below > max_len
        {
            return false;
        }
        if let Some(ku) = self.key_usage
            && (ku & 0x04) == 0
        {
            return false;
        }
        true
    }
}

fn read_der_tlv(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = input.split_first()?;
    let (&len_byte, rest) = rest.split_first()?;
    let (len, rest) = if len_byte < 0x80 {
        (usize::from(len_byte), rest)
    } else {
        let num_bytes = usize::from(len_byte & 0x7f);
        if num_bytes == 0 || num_bytes > 4 || rest.len() < num_bytes {
            return None;
        }
        let (len_slice, rem) = rest.split_at(num_bytes);
        if len_slice[0] == 0 {
            return None;
        }
        let mut len = 0usize;
        for &b in len_slice {
            len = (len << 8) | usize::from(b);
        }
        if len < 0x80 {
            return None;
        }
        (len, rem)
    };
    if rest.len() < len {
        return None;
    }
    let (content, trailing) = rest.split_at(len);
    Some((tag, content, trailing))
}

fn parse_basic_constraints_ext(der: &[u8]) -> Result<BasicConstraintsExt, QlError> {
    let invalid = || profile_error("invalid BasicConstraints certificate extension");
    let (tag, mut content, rem) = read_der_tlv(der).ok_or_else(invalid)?;
    if tag != 0x30 || !rem.is_empty() {
        return Err(invalid());
    }
    let mut is_ca = false;
    let mut path_len = None;
    if !content.is_empty() {
        let (next_tag, val, rest) = read_der_tlv(content).ok_or_else(invalid)?;
        if next_tag == 0x01 {
            if val.len() != 1 {
                return Err(invalid());
            }
            is_ca = val[0] != 0;
            content = rest;
        }
    }
    if !content.is_empty() {
        let (next_tag, val, rest) = read_der_tlv(content).ok_or_else(invalid)?;
        if next_tag != 0x02 || val.is_empty() || (val[0] & 0x80) != 0 || !rest.is_empty() {
            return Err(invalid());
        }
        let mut parsed = 0usize;
        for &b in val {
            parsed = parsed
                .checked_mul(256)
                .and_then(|acc| acc.checked_add(usize::from(b)))
                .ok_or_else(invalid)?;
        }
        path_len = Some(parsed);
    }
    Ok(BasicConstraintsExt { is_ca, path_len })
}

fn parse_key_usage_ext(der: &[u8]) -> Result<u8, QlError> {
    let invalid = || profile_error("invalid KeyUsage certificate extension");
    let (tag, content, rem) = read_der_tlv(der).ok_or_else(invalid)?;
    if tag != 0x03 || !rem.is_empty() || content.is_empty() || content[0] > 7 {
        return Err(invalid());
    }
    if content.len() == 1 {
        return Ok(0);
    }
    Ok(content[1])
}

fn parse_cert_extensions(
    cert: &x509_certificate::rfc5280::Certificate,
) -> Result<(Option<BasicConstraintsExt>, Option<u8>), QlError> {
    const OID_KEY_USAGE: &[u8] = &[85, 29, 15];
    const OID_BASIC_CONSTRAINTS: &[u8] = &[85, 29, 19];

    let mut basic_constraints = None;
    let mut key_usage = None;
    for ext in cert.iter_extensions() {
        let oid = ext.id.as_ref();
        if oid == OID_BASIC_CONSTRAINTS {
            if basic_constraints.is_some() {
                return Err(profile_error("duplicate BasicConstraints extension"));
            }
            let bytes = ext.value.clone().into_bytes();
            basic_constraints = Some(parse_basic_constraints_ext(bytes.as_ref())?);
        } else if oid == OID_KEY_USAGE {
            if key_usage.is_some() {
                return Err(profile_error("duplicate KeyUsage extension"));
            }
            let bytes = ext.value.clone().into_bytes();
            key_usage = Some(parse_key_usage_ext(bytes.as_ref())?);
        }
    }
    Ok((basic_constraints, key_usage))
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
        let (basic_constraints, key_usage) = parse_cert_extensions(&certificate)?;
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
            basic_constraints,
            key_usage,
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

fn anchor_valid_at(anchor: &CapturedX509Certificate, now: DateTime<Utc>) -> bool {
    anchor.validity_not_before() <= now && now <= anchor.validity_not_after()
}

fn anchor_can_issue(
    anchor: &CapturedX509Certificate,
    non_self_issued_intermediates_below: usize,
) -> bool {
    let Ok((bc, ku)) = parse_cert_extensions(anchor.as_ref()) else {
        return false;
    };
    if let Some(bc) = bc {
        if !bc.is_ca {
            return false;
        }
        if let Some(max_len) = bc.path_len
            && non_self_issued_intermediates_below > max_len
        {
            return false;
        }
    }
    if let Some(ku) = ku
        && (ku & 0x04) == 0
    {
        return false;
    }
    true
}

fn chain_dfs(
    embedded: &[EmbeddedCertificate],
    current: usize,
    depth: usize,
    non_self_issued_intermediates: usize,
    visited: &mut [bool],
    anchors: &[CapturedX509Certificate],
    now: DateTime<Utc>,
) -> bool {
    let certificate = &embedded[current];
    if !certificate.valid_at(now) {
        return false;
    }
    if anchors
        .iter()
        .any(|anchor| same_certificate(anchor, certificate) && anchor_valid_at(anchor, now))
    {
        return true;
    }
    if depth >= 8 {
        return false;
    }
    let next_intermediates = if depth >= 1 && !certificate.is_self_issued() {
        non_self_issued_intermediates + 1
    } else {
        non_self_issued_intermediates
    };
    if anchors.iter().any(|anchor| {
        anchor_valid_at(anchor, now)
            && certificate.issuer() == anchor.subject_name()
            && anchor_can_issue(anchor, next_intermediates)
            && anchor.key_algorithm().is_some_and(|algorithm| {
                certificate_issued_by(anchor.public_key_data().as_ref(), algorithm, certificate)
            })
    }) {
        return true;
    }
    for next in 0..embedded.len() {
        if visited[next] {
            continue;
        }
        let issuer = &embedded[next];
        if certificate.issuer() != issuer.subject()
            || !issuer.valid_at(now)
            || !issuer.can_issue_ca(next_intermediates)
        {
            continue;
        }
        let issued = issuer.key_algorithm().is_some_and(|algorithm| {
            certificate_issued_by(issuer.public_key(), algorithm, certificate)
        });
        if !issued {
            continue;
        }
        visited[next] = true;
        if chain_dfs(
            embedded,
            next,
            depth + 1,
            next_intermediates,
            visited,
            anchors,
            now,
        ) {
            return true;
        }
        visited[next] = false;
    }
    false
}

fn chain_reaches_trusted_certificate(
    embedded: &[EmbeddedCertificate],
    start: usize,
    anchors: &[CapturedX509Certificate],
    now: DateTime<Utc>,
) -> bool {
    if start >= embedded.len() {
        return false;
    }
    let mut visited = vec![false; embedded.len()];
    visited[start] = true;
    chain_dfs(embedded, start, 0, 0, &mut visited, anchors, now)
}

fn is_apple_provisioning_signer(certificate: &EmbeddedCertificate) -> bool {
    let org_is_apple = certificate
        .subject()
        .iter_organization()
        .any(|attr| attr.to_string().ok().as_deref() == Some("Apple Inc."));
    if !org_is_apple
        || certificate.basic_constraints.is_some_and(|bc| bc.is_ca)
        || certificate.key_usage.is_some_and(|usage| usage & 0x80 == 0)
    {
        return false;
    }
    let mut names = certificate.subject().iter_common_name();
    let Some(name) = names.next().and_then(|cn| cn.to_string().ok()) else {
        return false;
    };
    names.next().is_none() && name == "Apple iPhone OS Provisioning Profile Signing"
}

// SecPolicyCreateiPhoneProvisioningProfileSigning pins the issuer and the
// three-certificate path. Code-signing EKUs concern the app, not the CMS signer.
fn iphone_profile_chain(
    leaf: &EmbeddedCertificate,
    embedded: &[EmbeddedCertificate],
    anchors: &[CapturedX509Certificate],
    now: DateTime<Utc>,
) -> bool {
    if !leaf.valid_at(now) || !is_apple_provisioning_signer(leaf) {
        return false;
    }
    embedded.iter().any(|ca| {
        let mut names = ca.subject().iter_common_name();
        names.next().and_then(|v| v.to_string().ok()).as_deref()
            == Some("Apple iPhone Certification Authority")
            && names.next().is_none()
            && ca.subject() == leaf.issuer()
            && ca.valid_at(now)
            && ca.can_issue_ca(0)
            && ca
                .key_algorithm()
                .is_some_and(|alg| certificate_issued_by(ca.public_key(), alg, leaf))
            && anchors.iter().any(|root| {
                root.subject_name() == ca.issuer()
                    && !same_certificate(root, ca)
                    && anchor_valid_at(root, now)
                    && anchor_can_issue(root, 1)
                    && root.key_algorithm().is_some_and(|alg| {
                        certificate_issued_by(root.public_key_data().as_ref(), alg, ca)
                    })
            })
    })
}

#[cfg(all(debug_assertions, feature = "test-support"))]
static TEST_ROOT: std::sync::OnceLock<CapturedX509Certificate> = std::sync::OnceLock::new();

/// Accepts one more root for the rest of this test process, so that a fake Apple can issue
/// profiles. Every other check of the signer chain still applies.
#[cfg(all(debug_assertions, feature = "test-support"))]
pub fn trust_test_root(der: &[u8]) -> Result<(), QlError> {
    let root = CapturedX509Certificate::from_der(der)
        .map_err(|e| profile_error(format!("invalid test root: {e}")))?;
    TEST_ROOT
        .set(root)
        .map_err(|_| profile_error("a test root is already set"))
}

/// Authenticates the CMS envelope against Apple's trusted signing certificates,
/// then parses its signed content.
pub fn parse_verified_mobileprovision(bytes: &[u8]) -> Result<ProvisioningProfile, QlError> {
    let anchors = apple_codesign::KnownCertificate::all_roots()
        .iter()
        .map(|certificate| (*certificate).clone());
    #[cfg(all(debug_assertions, feature = "test-support"))]
    let anchors = anchors.chain(TEST_ROOT.get().cloned());
    let anchors: Vec<CapturedX509Certificate> = anchors.collect();
    parse_verified_mobileprovision_with_trust_and_policy(bytes, &anchors, true)
}

#[cfg(test)]
fn parse_verified_mobileprovision_with_trust(
    bytes: &[u8],
    anchors: &[CapturedX509Certificate],
) -> Result<ProvisioningProfile, QlError> {
    parse_verified_mobileprovision_with_trust_and_policy(bytes, anchors, false)
}

fn parse_verified_mobileprovision_with_trust_and_policy(
    bytes: &[u8],
    anchors: &[CapturedX509Certificate],
    require_apple_signer_identity: bool,
) -> Result<ProvisioningProfile, QlError> {
    use ring::signature::UnparsedPublicKey;

    let signed = SignedData::parse_ber(bytes)
        .map_err(|e| profile_error(format!("mobileprovision CMS envelope is invalid: {e}")))?;
    let content = signed
        .signed_content()
        .ok_or_else(|| profile_error("mobileprovision CMS envelope carries no signed content"))?;
    let embedded = parse_embedded_certificates(bytes)?;
    for i in 0..embedded.len() {
        for j in (i + 1)..embedded.len() {
            if embedded[i].certificate.tbs_certificate.issuer
                == embedded[j].certificate.tbs_certificate.issuer
                && embedded[i].certificate.tbs_certificate.serial_number
                    == embedded[j].certificate.tbs_certificate.serial_number
            {
                return Err(profile_error(
                    "mobileprovision CMS envelope contains duplicate certificate identities",
                ));
            }
        }
    }

    let mut signer_indexes = Vec::new();
    let mut signers = signed.signers().peekable();
    if signers.peek().is_none() {
        return Err(profile_error("mobileprovision CMS envelope has no signers"));
    }
    for signer in signers {
        signer
            .verify_message_digest_with_signed_data(&signed)
            .map_err(|e| profile_error(format!("mobileprovision digest is invalid: {e}")))?;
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
        let matched = &embedded[index];
        let key_algorithm = matched
            .key_algorithm()
            .ok_or_else(|| profile_error("mobileprovision signer key algorithm is unsupported"))?;
        let verification_algorithm = signer
            .signature_algorithm()
            .resolve_verification_algorithm(key_algorithm)
            .map_err(|e| {
                profile_error(format!("mobileprovision signature algorithm error: {e}"))
            })?;
        let signed_content = signer.signed_content_with_signed_data(&signed);
        UnparsedPublicKey::new(verification_algorithm, matched.public_key())
            .verify(&signed_content, signer.signature())
            .map_err(|_| profile_error("mobileprovision signature is invalid"))?;
        signer_indexes.push(index);
    }

    let now = Utc::now();
    for index in signer_indexes {
        if require_apple_signer_identity
            && !iphone_profile_chain(&embedded[index], &embedded, anchors, now)
        {
            return Err(profile_error(
                "mobileprovision signer certificate is not an Apple provisioning signer",
            ));
        }
        if !require_apple_signer_identity
            && !chain_reaches_trusted_certificate(&embedded, index, anchors, now)
        {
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
    signing_team_id: Option<&str>,
    target_udid: Option<&str>,
    now: DateTime<Utc>,
) -> Result<(), QlError> {
    let expiration = profile
        .expiration_date
        .ok_or_else(|| profile_error("provisioning profile has no expiration date"))?;
    if expiration <= now {
        return Err(profile_error("provisioning profile has expired"));
    }
    if let (Some(profile_team), Some(certificate_team)) =
        (profile.team_id.as_deref(), signing_team_id)
        && profile_team != certificate_team
    {
        return Err(profile_error(
            "provisioning profile belongs to a different team than the signing certificate",
        ));
    }
    if let Some(udid) = target_udid
        && !profile.provisions_all_devices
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
        .ok_or_else(|| {
            QlError::new(
                ErrorCode::IpaInvalidPlist,
                "mobileprovision is missing UUID",
                false,
            )
        })?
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
    let provisions_all_devices = dict
        .get("ProvisionsAllDevices")
        .and_then(Value::as_boolean)
        .unwrap_or(false);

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
        provisions_all_devices,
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

    if bundle_id.is_empty() || bundle_id.contains('*') {
        return Err(crate::profile_error(
            "bundle identifier cannot be empty or contain wildcards",
        ));
    }

    let parse = |xml: &str| {
        plist::from_bytes::<plist::Dictionary>(xml.as_bytes())
            .map_err(|_| crate::profile_error("entitlements must be a valid plist dictionary"))
    };
    let mut entitlements = parse(profile_xml)?;
    let (application_id, wildcard_group) =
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
            (application_id, format!("{prefix}.*"))
        } else {
            return Err(crate::profile_error(
                "profile is missing an application identifier",
            ));
        };

    // Validate requested overrides against original profile grants before expanding wildcards.
    let mut requested_keys = std::collections::HashSet::new();
    let mut validated_requests = Vec::new();
    if let Some(xml) = requested_xml {
        for (key, value) in parse(xml)? {
            let allowed = if key == APP_ID {
                value.as_string() == Some(application_id.as_str())
            } else {
                entitlements
                    .get(&key)
                    .is_some_and(|grant| match key.as_str() {
                        TEAM_ID => grant == &value,
                        _ => permits_value(grant, &value),
                    })
            };
            if !allowed {
                return Err(crate::profile_error(format!(
                    "profile does not grant requested entitlement {key}"
                )));
            }
            requested_keys.insert(key.clone());
            validated_requests.push((key, value));
        }
    }

    entitlements.insert(APP_ID.to_owned(), Value::String(application_id.clone()));
    if !requested_keys.contains("beta-reports-active") {
        entitlements.remove("beta-reports-active");
    }
    if let Some(groups) = entitlements
        .get_mut("keychain-access-groups")
        .and_then(Value::as_array_mut)
    {
        for group in groups.iter_mut() {
            if group.as_string() == Some(wildcard_group.as_str()) {
                *group = Value::String(application_id.clone());
            }
        }
    }

    for (key, value) in validated_requests {
        entitlements.insert(key, value);
    }

    let keys: Vec<String> = entitlements.keys().cloned().collect();
    for key in keys {
        if key == APP_ID || requested_keys.contains(&key) {
            continue;
        }
        if let Some(val) = entitlements.get_mut(&key)
            && !strip_wildcard_grants(val)
        {
            entitlements.remove(&key);
        }
    }

    let mut xml = Vec::new();
    plist::to_writer_xml(&mut xml, &entitlements)
        .map_err(|_| crate::profile_error("cannot encode entitlements"))?;
    String::from_utf8(xml).map_err(|_| crate::profile_error("cannot encode entitlements"))
}

fn strip_wildcard_grants(value: &mut Value) -> bool {
    match value {
        Value::String(s) => !s.contains('*'),
        Value::Array(arr) => {
            arr.retain_mut(strip_wildcard_grants);
            !arr.is_empty()
        }
        Value::Dictionary(dict) => {
            let keys: Vec<String> = dict.keys().cloned().collect();
            for k in keys {
                if let Some(v) = dict.get_mut(&k)
                    && !strip_wildcard_grants(v)
                {
                    dict.remove(&k);
                }
            }
            !dict.is_empty()
        }
        _ => true,
    }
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

    #[test]
    fn iphone_policy_pins_issuer_and_depth() {
        let mut root_params = CertificateParams::default();
        root_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let root_key = KeyPair::generate().unwrap();
        let root = root_params.self_signed(&root_key).unwrap();
        let root_issuer = Issuer::from_params(&root_params, &root_key);
        let anchors = [CapturedX509Certificate::from_der(root.der().as_ref()).unwrap()];
        for (name, accepted) in [
            ("Apple iPhone Certification Authority", true),
            ("Other CA", false),
        ] {
            let mut ca = CertificateParams::default();
            ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
            ca.distinguished_name.push(DnType::CommonName, name);
            let key = KeyPair::generate().unwrap();
            let intermediate = ca.signed_by(&key, &root_issuer).unwrap();
            let issuer = Issuer::from_params(&ca, &key);
            let mut params = CertificateParams::default();
            params.distinguished_name.push(
                DnType::CommonName,
                "Apple iPhone OS Provisioning Profile Signing",
            );
            params
                .distinguished_name
                .push(DnType::OrganizationName, "Apple Inc.");
            let leaf = embedded_from_der(
                params
                    .signed_by(&KeyPair::generate().unwrap(), &issuer)
                    .unwrap()
                    .der()
                    .as_ref(),
            );
            assert_eq!(
                iphone_profile_chain(
                    &leaf,
                    &[embedded_from_der(intermediate.der().as_ref())],
                    &anchors,
                    Utc::now()
                ),
                accepted
            );
            assert!(!iphone_profile_chain(&leaf, &[], &anchors, Utc::now()));
        }
    }

    #[test]
    fn profile_signer_role_requires_a_specific_non_ca_leaf() {
        for (name, accepted) in [
            ("Apple iPhone OS Provisioning Profile Signing", true),
            ("Apple Development: Example", false),
            ("Unrelated Apple Service", false),
        ] {
            let mut params = CertificateParams::default();
            params
                .distinguished_name
                .push(DnType::OrganizationName, "Apple Inc.");
            params.distinguished_name.push(DnType::CommonName, name);
            let key = KeyPair::generate().unwrap();
            let mut cert = embedded_from_der(params.self_signed(&key).unwrap().der().as_ref());
            assert_eq!(is_apple_provisioning_signer(&cert), accepted);
            cert.key_usage = Some(0x04);
            assert!(!is_apple_provisioning_signer(&cert));
        }
    }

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
        let (basic_constraints, key_usage) = parse_cert_extensions(&certificate).unwrap();
        EmbeddedCertificate {
            signature: certificate.signature.octet_bytes().to_vec(),
            certificate,
            public_key,
            key_algorithm,
            tbs_raw,
            signature_algorithm,
            basic_constraints,
            key_usage,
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
            provisions_all_devices: false,
            developer_certificates: vec![b"certificate".to_vec()],
            entitlements_xml: None,
        };
        assert!(
            validate_profile_for_signing(
                &profile,
                Some(b"certificate"),
                Some("TEAM"),
                Some("00008130-001234567890001e"),
                now
            )
            .is_ok()
        );
        assert!(
            validate_profile_for_signing(
                &profile,
                Some(b"other"),
                None,
                Some("00008130-001234567890001E"),
                now
            )
            .is_err()
        );
        assert!(
            validate_profile_for_signing(
                &profile,
                Some(b"certificate"),
                None,
                Some("00008130-9999999999999999"),
                now
            )
            .is_err()
        );
        let wrong_team = validate_profile_for_signing(
            &profile,
            Some(b"certificate"),
            Some("OTHERTEAM"),
            Some("00008130-001234567890001E"),
            now,
        )
        .unwrap_err();
        assert_eq!(wrong_team.code, ErrorCode::SigningProfileInvalid);
        assert!(wrong_team.message.contains("different team"));
        let mut expired = profile.clone();
        expired.expiration_date = Some(now - chrono::Duration::seconds(1));
        assert!(validate_profile_for_signing(&expired, None, None, None, now).is_err());
        expired.expiration_date = None;
        assert!(validate_profile_for_signing(&expired, None, None, None, now).is_err());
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

    #[test]
    fn truncated_or_foreign_cms_envelopes_are_rejected() {
        let (cms, signer, _root) = signed_profile_fixture();
        let anchors = std::slice::from_ref(&signer);
        for cut in [0, 1, 16, cms.len() / 2, cms.len() - 1] {
            assert!(parse_verified_mobileprovision_with_trust(&cms[..cut], anchors).is_err());
        }
        let mut corrupted_signature = cms.clone();
        let last = corrupted_signature.len() - 1;
        corrupted_signature[last] ^= 0x01;
        assert!(parse_verified_mobileprovision_with_trust(&corrupted_signature, anchors).is_err());
        // The production verifier accepts only Apple's provisioning signer chain.
        assert!(parse_verified_mobileprovision(&cms).is_err());
    }

    #[test]
    fn rejects_cms_signer_confusion_decoy_certificate() {
        let mut root_params = CertificateParams::default();
        root_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        root_params
            .distinguished_name
            .push(DnType::CommonName, "Quantloadly Test Root");
        let root_key = KeyPair::generate().unwrap();
        let root = root_params.self_signed(&root_key).unwrap();
        let root_issuer = Issuer::from_params(&root_params, &root_key);

        let mut real_params = CertificateParams::default();
        real_params
            .distinguished_name
            .push(DnType::CommonName, "Real Signer");
        real_params.serial_number = Some(42u64.into());
        let real_key = KeyPair::generate().unwrap();
        let real_cert = real_params.signed_by(&real_key, &root_issuer).unwrap();
        let real_captured = CapturedX509Certificate::from_der(real_cert.der().as_ref()).unwrap();

        // Decoy CA with superset issuer DN (CN=Quantloadly Test Root + O=Extra) and same serial 42.
        let mut decoy_ca_params = CertificateParams::default();
        decoy_ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        decoy_ca_params
            .distinguished_name
            .push(DnType::CommonName, "Quantloadly Test Root");
        decoy_ca_params
            .distinguished_name
            .push(DnType::OrganizationName, "Extra RDN");
        let decoy_ca_key = KeyPair::generate().unwrap();
        let _decoy_ca = decoy_ca_params.self_signed(&decoy_ca_key).unwrap();
        let decoy_ca_issuer = Issuer::from_params(&decoy_ca_params, &decoy_ca_key);

        let mut decoy_params = CertificateParams::default();
        decoy_params
            .distinguished_name
            .push(DnType::CommonName, "Decoy Signer");
        decoy_params.serial_number = Some(42u64.into());
        let decoy_key = KeyPair::generate().unwrap();
        let decoy_cert = decoy_params
            .signed_by(&decoy_key, &decoy_ca_issuer)
            .unwrap();
        let decoy_captured = CapturedX509Certificate::from_der(decoy_cert.der().as_ref()).unwrap();

        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>UUID</key><string>11111111-2222-3333-4444-555555555555</string>
  <key>ExpirationDate</key><date>{}</date>
</dict></plist>"#,
            (Utc::now() + chrono::Duration::days(7)).format("%Y-%m-%dT%H:%M:%SZ")
        );

        let decoy_signing_key =
            x509_certificate::InMemorySigningKeyPair::from_pkcs8_der(decoy_key.serialize_der())
                .unwrap();
        // SignerInfo claims issuer=Quantloadly Test Root, serial=42 (matching real_cert),
        // while signature is produced with decoy_key and decoy_captured is at index 0.
        let forged_cms = SignedDataBuilder::default()
            .content_inline(xml.into_bytes())
            .certificate(decoy_captured)
            .certificate(real_captured)
            .certificate(CapturedX509Certificate::from_der(root.der().as_ref()).unwrap())
            .signer(SignerBuilder::new(
                &decoy_signing_key,
                CapturedX509Certificate::from_der(real_cert.der().as_ref()).unwrap(),
            ))
            .build_der()
            .unwrap();
        let root_anchor = CapturedX509Certificate::from_der(root.der().as_ref()).unwrap();
        assert!(parse_verified_mobileprovision_with_trust(&forged_cms, &[root_anchor]).is_err());
    }

    #[test]
    fn rejects_non_ca_intermediate_and_missing_key_cert_sign() {
        let mut root_params = CertificateParams::default();
        root_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        root_params
            .distinguished_name
            .push(DnType::CommonName, "Root");
        let root_key = KeyPair::generate().unwrap();
        let root = root_params.self_signed(&root_key).unwrap();
        let root_issuer = Issuer::from_params(&root_params, &root_key);

        // Leaf without IsCa::Ca acting as intermediate CA.
        let mut non_ca_params = CertificateParams::default();
        non_ca_params
            .distinguished_name
            .push(DnType::CommonName, "End Entity");
        let non_ca_key = KeyPair::generate().unwrap();
        let non_ca = non_ca_params.signed_by(&non_ca_key, &root_issuer).unwrap();
        let non_ca_issuer = Issuer::from_params(&non_ca_params, &non_ca_key);

        let leaf_key = KeyPair::generate().unwrap();
        let sub_leaf = CertificateParams::default()
            .signed_by(&leaf_key, &non_ca_issuer)
            .unwrap();

        let chain = [
            embedded_from_der(sub_leaf.der().as_ref()),
            embedded_from_der(non_ca.der().as_ref()),
            embedded_from_der(root.der().as_ref()),
        ];
        let anchor = CapturedX509Certificate::from_der(root.der().as_ref()).unwrap();
        assert!(!chain_reaches_trusted_certificate(
            &chain,
            0,
            std::slice::from_ref(&anchor),
            Utc::now()
        ));

        // CA with BasicConstraints(cA=true) but KeyUsage lacking keyCertSign.
        let mut no_kcs_params = CertificateParams::default();
        no_kcs_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        no_kcs_params.key_usages = vec![rcgen::KeyUsagePurpose::DigitalSignature];
        no_kcs_params
            .distinguished_name
            .push(DnType::CommonName, "No KeyCertSign CA");
        let no_kcs_key = KeyPair::generate().unwrap();
        let no_kcs = no_kcs_params.signed_by(&no_kcs_key, &root_issuer).unwrap();
        let no_kcs_issuer = Issuer::from_params(&no_kcs_params, &no_kcs_key);
        let leaf2 = CertificateParams::default()
            .signed_by(&leaf_key, &no_kcs_issuer)
            .unwrap();
        let chain2 = [
            embedded_from_der(leaf2.der().as_ref()),
            embedded_from_der(no_kcs.der().as_ref()),
            embedded_from_der(root.der().as_ref()),
        ];
        assert!(!chain_reaches_trusted_certificate(
            &chain2,
            0,
            &[anchor],
            Utc::now()
        ));
    }

    #[test]
    fn rejects_app_store_profile_without_provisioned_devices_for_device_target() {
        let now = Utc::now();
        let app_store_profile = ProvisioningProfile {
            uuid: "appstore".to_owned(),
            name: "App Store".to_owned(),
            team_id: Some("TEAM".to_owned()),
            expiration_date: Some(now + chrono::Duration::days(7)),
            provisioned_devices: Vec::new(),
            provisions_all_devices: false,
            developer_certificates: Vec::new(),
            entitlements_xml: None,
        };
        assert!(
            validate_profile_for_signing(
                &app_store_profile,
                None,
                Some("TEAM"),
                Some("00008130-001234567890001E"),
                now
            )
            .is_err()
        );

        let mut enterprise_profile = app_store_profile;
        enterprise_profile.provisions_all_devices = true;
        assert!(
            validate_profile_for_signing(
                &enterprise_profile,
                None,
                Some("TEAM"),
                Some("00008130-001234567890001E"),
                now
            )
            .is_ok()
        );
    }

    #[test]
    fn requested_keychain_access_group_can_narrow_wildcard_grant() {
        let profile = r#"<plist><dict>
            <key>application-identifier</key><string>TEAM.*</string>
            <key>keychain-access-groups</key><array><string>TEAM.*</string></array>
            <key>com.apple.developer.associated-domains</key><string>*</string>
            <key>beta-reports-active</key><true/>
        </dict></plist>"#;
        let requested = r#"<plist><dict>
            <key>keychain-access-groups</key><array><string>TEAM.com.example.shared</string></array>
        </dict></plist>"#;
        let xml = derive_entitlements(profile, Some(requested), "com.example.app").unwrap();
        let dict: plist::Dictionary = plist::from_bytes(xml.as_bytes()).unwrap();
        assert_eq!(
            dict["application-identifier"].as_string(),
            Some("TEAM.com.example.app")
        );
        assert_eq!(
            dict["keychain-access-groups"].as_array().unwrap()[0].as_string(),
            Some("TEAM.com.example.shared")
        );
        assert!(!dict.contains_key("com.apple.developer.associated-domains"));
        assert!(!dict.contains_key("beta-reports-active"));
    }
}
