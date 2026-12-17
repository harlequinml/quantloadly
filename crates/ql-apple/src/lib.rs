//! Apple GrandSlam & Developer Services protocol layer.

pub mod developer;
pub mod errors;
pub mod groups;
pub mod gsa;
pub mod profile;

use serde::{Deserialize, Serialize};

/// Origin of Anisette headers used for an Apple session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnisetteOrigin {
    /// Native macOS AuthKit / AOSKit (macOS <= 26) or remote Mac-hosted Anisette v3.
    Mac,
    /// Built-in emulated Android ADI or remote Android Anisette v3.
    Android,
    /// Remote Windows ADI Anisette v3.
    Windows,
}

impl AnisetteOrigin {
    pub fn advertised(info: &str, agent: &str) -> Self {
        let claim = format!("{info} {agent}").to_ascii_lowercase();
        if claim.contains("android") {
            Self::Android
        } else if claim.contains("windows") {
            Self::Windows
        } else {
            Self::Mac
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mac => "mac",
            Self::Android => "android",
            Self::Windows => "windows",
        }
    }
}

/// Request class used to select the matching `X-Mme-Client-Info` and `Content-Type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestClass {
    UrlBag,
    MachineProvisioning,
    GsaLoginSrp,
    GsaTwoFactorValidate,
    GsaTwoFactorSms,
    XcodeAppToken,
    DeveloperServices,
}

/// Platform identity claimed on an outbound Apple request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimedPlatform {
    Mac,
    Android,
    Windows,
}

/// Resolved request claim from the centralized `claim_for` table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claim {
    pub platform: ClaimedPlatform,
    pub content_type: &'static str,
}

/// Centralized platform-claim table preventing `-80045` (login claim mismatch)
/// and `-80046` (Xcode token rejected for Android claim) while using `text/xml`
/// to avoid edge `403` rejections.
#[must_use]
pub fn claim_for(request_class: RequestClass, origin: AnisetteOrigin) -> Claim {
    let platform = match (request_class, origin) {
        (_, AnisetteOrigin::Mac) => ClaimedPlatform::Mac,
        (RequestClass::XcodeAppToken | RequestClass::DeveloperServices, _) => ClaimedPlatform::Mac,
        (_, AnisetteOrigin::Android) => ClaimedPlatform::Android,
        (_, AnisetteOrigin::Windows) => ClaimedPlatform::Windows,
    };

    let content_type = match request_class {
        RequestClass::GsaTwoFactorSms => "application/json",
        RequestClass::DeveloperServices => "text/x-xml-plist",
        _ => "text/xml",
    };

    Claim {
        platform,
        content_type,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_origin_claims_mac_everywhere() {
        for class in [
            RequestClass::UrlBag,
            RequestClass::MachineProvisioning,
            RequestClass::GsaLoginSrp,
            RequestClass::GsaTwoFactorValidate,
            RequestClass::XcodeAppToken,
            RequestClass::DeveloperServices,
        ] {
            let c = claim_for(class, AnisetteOrigin::Mac);
            assert_eq!(c.platform, ClaimedPlatform::Mac);
            assert_eq!(
                c.content_type,
                if class == RequestClass::DeveloperServices {
                    "text/x-xml-plist"
                } else {
                    "text/xml"
                }
            );
        }
    }

    #[test]
    fn android_origin_switches_to_mac_for_xcode_token_and_dev_services() {
        assert_eq!(
            claim_for(RequestClass::GsaLoginSrp, AnisetteOrigin::Android).platform,
            ClaimedPlatform::Android
        );
        assert_eq!(
            claim_for(RequestClass::XcodeAppToken, AnisetteOrigin::Android).platform,
            ClaimedPlatform::Mac
        );
        assert_eq!(
            claim_for(RequestClass::DeveloperServices, AnisetteOrigin::Android).platform,
            ClaimedPlatform::Mac
        );
    }

    #[test]
    fn sms_2fa_uses_json_content_type() {
        assert_eq!(
            claim_for(RequestClass::GsaTwoFactorSms, AnisetteOrigin::Mac).content_type,
            "application/json"
        );
    }
}
