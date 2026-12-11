//! Pluggable Anisette provider layer (`Auto`, `RemoteMac`, `RemoteAlt`, `System`)
//! with full Remote Anisette v3 WebSocket provisioning and `/v3/get_headers`.

mod remote_url;

use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use chrono::{DateTime, SubsecRound, Utc};
use futures::{SinkExt, StreamExt};
use plist::{Dictionary, Value};
use ql_apple::AnisetteOrigin;
use ql_apple::profile::{
    apple_http_builder, read_response_body, read_response_text, validate_apple_url,
};
use ql_types::{ErrorCode, QlError};
use remote_url::{PublicDns, endpoint, public_addresses, validate_remote_url};
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderValue};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio_tungstenite::client_async_tls_with_config;
use tokio_tungstenite::tungstenite::{Message, protocol::WebSocketConfig};
use tracing::warn;
use uuid::Uuid;

/// Default curated public Remote Anisette v3 servers (Mac ADI, verified live in M0 Spike 2).
pub const DEFAULT_REMOTE_SERVERS: &[&str] = &[
    "https://new.ani.sidestore.io",
    "https://mac-ani.jkcoxson.com",
    "https://ani.iloader.app",
    "https://ani.sidestore.io",
];

/// User-selectable Remote Anisette v3 server mode in Settings.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnisetteMode {
    #[default]
    #[serde(alias = "remote_mac", alias = "system")]
    Auto,
    #[serde(alias = "remote_alt")]
    Sidestore,
    Jkcoxson,
    Iloader,
}

/// Snapshot of Anisette provider status for UI transparency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnisetteStatus {
    pub active_mode: AnisetteMode,
    pub active_provider: String,
    pub origin: AnisetteOrigin,
    pub available: bool,
    pub remote_consent_accepted: bool,
}

/// Client info advertised by a Remote Anisette v3 server (`/v3/client_info`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteClientInfo {
    pub client_info: String,
    pub user_agent: String,
}

/// Persistent Remote Anisette v3 machine provisioning state.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnisetteV3State {
    pub keychain_identifier: Vec<u8>,
    pub device_id: String,
    pub adi_pb: Option<String>,
}

impl AnisetteV3State {
    #[must_use]
    pub fn generate() -> Self {
        let mut id = vec![0u8; 16];
        for b in &mut id {
            *b = rand::random();
        }
        Self {
            keychain_identifier: id,
            device_id: Uuid::new_v4().to_string().to_uppercase(),
            adi_pb: None,
        }
    }

    #[must_use]
    pub fn md_lu_hex(&self) -> String {
        let hash = Sha256::digest(&self.keychain_identifier);
        hex::encode(hash)
    }

    #[must_use]
    pub fn is_provisioned(&self) -> bool {
        self.adi_pb.as_deref().is_some_and(|s| !s.is_empty())
    }
}

/// Fresh Anisette headers returned by a provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnisetteHeaders {
    pub machine_id: String,
    pub one_time_password: String,
    pub routing_info: String,
    pub device_id: String,
    pub local_user_id: String,
    pub client_time: DateTime<Utc>,
    pub client_info: String,
    pub user_agent: String,
    pub origin: AnisetteOrigin,
}

impl AnisetteHeaders {
    /// Formats `X-Apple-I-Client-Time` in RFC 3339 UTC (`YYYY-MM-DDTHH:MM:SSZ`).
    #[must_use]
    pub fn formatted_time(&self) -> String {
        self.client_time
            .round_subsecs(0)
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    }

    /// Builds the `cpd` (client-provided data) plist dictionary for GrandSlam requests.
    #[must_use]
    pub fn to_cpd(&self) -> Dictionary {
        let mut d = Dictionary::new();
        d.insert(
            "X-Apple-I-Client-Time".to_owned(),
            Value::String(self.formatted_time()),
        );
        d.insert(
            "X-Apple-I-MD".to_owned(),
            Value::String(self.one_time_password.clone()),
        );
        d.insert(
            "X-Apple-I-MD-LU".to_owned(),
            Value::String(self.local_user_id.clone()),
        );
        d.insert(
            "X-Apple-I-MD-M".to_owned(),
            Value::String(self.machine_id.clone()),
        );
        d.insert(
            "X-Apple-I-MD-RINFO".to_owned(),
            Value::String(self.routing_info.clone()),
        );
        d.insert("X-Apple-I-SRL-NO".to_owned(), Value::String("0".to_owned()));
        d.insert(
            "X-Apple-I-TimeZone".to_owned(),
            Value::String("UTC".to_owned()),
        );
        d.insert(
            "X-Apple-Locale".to_owned(),
            Value::String("en_US".to_owned()),
        );
        d.insert(
            "X-Mme-Device-Id".to_owned(),
            Value::String(self.device_id.clone()),
        );
        d.insert("bootstrap".to_owned(), Value::Boolean(true));
        d.insert("icscrec".to_owned(), Value::Boolean(true));
        d.insert("pbe".to_owned(), Value::Boolean(false));
        d.insert("prkgen".to_owned(), Value::Boolean(true));
        d.insert("svct".to_owned(), Value::String("iCloud".to_owned()));
        d
    }

    /// Inserts Anisette headers into an HTTP `HeaderMap`.
    pub fn insert_into_headers(&self, headers: &mut HeaderMap) -> Result<(), QlError> {
        let pairs = [
            ("X-Apple-I-MD", self.one_time_password.as_str()),
            ("X-Apple-I-MD-M", self.machine_id.as_str()),
            ("X-Apple-I-MD-RINFO", self.routing_info.as_str()),
            ("X-Apple-I-MD-LU", self.local_user_id.as_str()),
            ("X-Mme-Device-Id", self.device_id.as_str()),
            ("X-Apple-I-TimeZone", "UTC"),
            ("X-Apple-Locale", "en_US"),
        ];
        for (k, v) in pairs {
            let val = HeaderValue::from_str(v).map_err(|e| {
                QlError::new(
                    ErrorCode::EnvAnisetteUnavailable,
                    format!("invalid header value for {k}: {e}"),
                    false,
                )
            })?;
            headers.insert(k, val);
        }
        let time_str = self.formatted_time();
        let time_val = HeaderValue::from_str(&time_str).map_err(|e| {
            QlError::new(
                ErrorCode::EnvAnisetteUnavailable,
                format!("invalid client time header: {e}"),
                false,
            )
        })?;
        headers.insert("X-Apple-I-Client-Time", time_val);
        Ok(())
    }
}

#[async_trait]
pub trait AnisetteProvider: Send + Sync {
    fn name(&self) -> &str;
    fn origin(&self) -> AnisetteOrigin;
    async fn fetch_client_info(&self) -> Result<RemoteClientInfo, QlError>;
}

#[derive(Debug, Deserialize)]
#[serde(tag = "result")]
enum ProvisioningMsg {
    GiveIdentifier,
    GiveStartProvisioningData,
    GiveEndProvisioningData {
        cpim: String,
    },
    ProvisioningSuccess {
        adi_pb: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum GetHeadersResp {
    Ok {
        #[serde(rename = "X-Apple-I-MD-M")]
        machine_id: String,
        #[serde(rename = "X-Apple-I-MD")]
        one_time_password: String,
        #[serde(rename = "X-Apple-I-MD-RINFO")]
        routing_info: String,
    },
    Err {
        message: String,
    },
}

/// Remote Anisette v3 provider with multi-server failover, WebSocket provisioning, and privacy consent gating (§3.6).
#[derive(Debug, Clone)]
pub struct RemoteV3AnisetteProvider {
    servers: Vec<String>,
    consent_accepted: bool,
    client: reqwest::Client,
    apple_client: reqwest::Client,
}

impl RemoteV3AnisetteProvider {
    pub fn new(servers: Vec<String>, consent_accepted: bool) -> Result<Self, QlError> {
        for server in &servers {
            validate_remote_url(server).map_err(remote_policy_error)?;
        }
        let client = reqwest::Client::builder()
            .https_only(true)
            .no_proxy()
            .dns_resolver(std::sync::Arc::new(PublicDns))
            .connect_timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(15))
            .http1_title_case_headers()
            .build()
            .map_err(|e| {
                QlError::new(
                    ErrorCode::EnvAnisetteUnavailable,
                    format!("failed to build HTTP client: {e}"),
                    true,
                )
            })?;
        let apple_client = apple_http_builder().build().map_err(|e| {
            QlError::new(
                ErrorCode::AppleGrandSlamUnavailable,
                format!("failed to build Apple provisioning client: {e}"),
                true,
            )
        })?;
        Ok(Self {
            servers,
            consent_accepted,
            client,
            apple_client,
        })
    }

    pub fn with_defaults(consent_accepted: bool) -> Result<Self, QlError> {
        Self::new(
            DEFAULT_REMOTE_SERVERS
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            consent_accepted,
        )
    }

    fn require_consent(&self) -> Result<(), QlError> {
        if self.consent_accepted {
            Ok(())
        } else {
            Err(remote_policy_error(
                "Enable Remote Anisette in Settings to contact third-party servers.",
            ))
        }
    }

    /// Probes a specific Remote Anisette v3 server `/v3/client_info` endpoint.
    pub async fn check_server_health(&self, base_url: &str) -> Result<RemoteClientInfo, QlError> {
        self.require_consent()?;
        let url = endpoint(base_url, "client_info").map_err(remote_policy_error)?;
        let resp = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|e| {
                QlError::new(
                    ErrorCode::EnvAnisetteUnavailable,
                    format!("anisette server {base_url} unreachable: {e}"),
                    true,
                )
            })?
            .error_for_status()
            .map_err(|e| {
                QlError::new(
                    ErrorCode::EnvAnisetteUnavailable,
                    format!("anisette server {base_url} returned error: {e}"),
                    true,
                )
            })?;

        let body = read_response_body(resp, ErrorCode::EnvAnisetteUnavailable).await?;
        serde_json::from_slice::<RemoteClientInfo>(&body).map_err(|e| {
            QlError::new(
                ErrorCode::EnvAnisetteUnavailable,
                format!("invalid /v3/client_info JSON from {base_url}: {e}"),
                true,
            )
        })
    }

    /// Picks the first reachable remote Anisette v3 server and returns `(base_url, client_info)`.
    pub async fn pick_working_server(&self) -> Result<(String, RemoteClientInfo), QlError> {
        self.require_consent()?;
        let mut last_err = QlError::new(
            ErrorCode::EnvAnisetteUnavailable,
            "no remote Anisette servers configured",
            false,
        );
        for server in &self.servers {
            match self.check_server_health(server).await {
                Ok(info) => return Ok((server.clone(), info)),
                Err(e) => {
                    warn!(server = %server, error = %e, "remote Anisette server failed; trying next");
                    last_err = e;
                }
            }
        }
        Err(last_err)
    }

    /// Provisions `state` via Remote Anisette v3 WebSocket (`/v3/provisioning_session`)
    /// against Apple's `midStartProvisioning` & `midFinishProvisioning` endpoints.
    pub async fn provision_state(
        &self,
        base_url: &str,
        client_info: &RemoteClientInfo,
        start_url: &str,
        finish_url: &str,
        state: &mut AnisetteV3State,
    ) -> Result<(), QlError> {
        self.require_consent()?;
        let _ = validate_apple_url(start_url)?;
        let _ = validate_apple_url(finish_url)?;
        let mut ws_url = endpoint(base_url, "provisioning_session").map_err(remote_policy_error)?;
        ws_url
            .set_scheme("wss")
            .map_err(|_| remote_policy_error("invalid Anisette WebSocket URL"))?;

        tokio::time::timeout(Duration::from_secs(45), async {
            let host = ws_url
                .host_str()
                .ok_or_else(|| remote_policy_error("missing Anisette host"))?;
            let addresses = public_addresses(host.trim_matches(['[', ']']), 443)
                .await
                .map_err(remote_policy_error)?;
            let stream = tokio::net::TcpStream::connect(addresses.as_slice())
                .await
                .map_err(|e| {
                    QlError::new(
                        ErrorCode::EnvAnisetteUnavailable,
                        format!("Anisette connection failed: {e}"),
                        true,
                    )
                })?;
            let mut config = WebSocketConfig::default();
            config.max_frame_size = Some(64 * 1024);
            config.max_message_size = Some(64 * 1024);
            let (mut ws, _) =
                client_async_tls_with_config(ws_url.as_str(), stream, Some(config), None)
                    .await
                    .map_err(|e| {
                        QlError::new(
                            ErrorCode::EnvAnisetteUnavailable,
                            format!("Anisette WebSocket handshake failed: {e}"),
                            true,
                        )
                    })?;

            let mut next = ProvisioningStep::Identifier;
            for _ in 0..12 {
                let Some(frame) = ws.next().await else { break };
                let msg = frame.map_err(|e| {
                    QlError::new(
                        ErrorCode::EnvAnisetteUnavailable,
                        format!("Anisette WebSocket error: {e}"),
                        true,
                    )
                })?;
                let text = match msg {
                    Message::Text(t) => t.to_string(),
                    Message::Close(_) => {
                        return Err(QlError::new(
                            ErrorCode::EnvAnisetteUnavailable,
                            "Anisette provisioning WebSocket closed unexpectedly",
                            true,
                        ));
                    }
                    _ => continue,
                };

                let parsed: ProvisioningMsg = serde_json::from_str(&text).map_err(|e| {
                    QlError::new(
                        ErrorCode::EnvAnisetteUnavailable,
                        format!("invalid Anisette provisioning message: {e}"),
                        false,
                    )
                })?;

                if matches!(parsed, ProvisioningMsg::Other) {
                    continue;
                }
                next = next.advance(&parsed)?;
                match parsed {
                    ProvisioningMsg::GiveIdentifier => {
                        let b64 = base64::engine::general_purpose::STANDARD
                            .encode(&state.keychain_identifier);
                        let reply = serde_json::json!({ "identifier": b64 }).to_string();
                        ws.send(Message::Text(reply.into())).await.map_err(|e| {
                            QlError::new(
                                ErrorCode::EnvAnisetteUnavailable,
                                format!("failed sending identifier: {e}"),
                                true,
                            )
                        })?;
                    }
                    ProvisioningMsg::GiveStartProvisioningData => {
                        let mut root = Dictionary::new();
                        root.insert("Header".to_owned(), Value::Dictionary(Dictionary::new()));
                        root.insert("Request".to_owned(), Value::Dictionary(Dictionary::new()));
                        let resp = self
                            .post_apple_provisioning_plist(start_url, client_info, state, &root)
                            .await?;
                        let spim =
                            resp.get("spim").and_then(Value::as_string).ok_or_else(|| {
                                QlError::new(
                                    ErrorCode::EnvAnisetteUnavailable,
                                    "Apple startMachineProvisioning response missing spim",
                                    true,
                                )
                            })?;
                        let reply = serde_json::json!({ "spim": spim }).to_string();
                        ws.send(Message::Text(reply.into())).await.map_err(|e| {
                            QlError::new(
                                ErrorCode::EnvAnisetteUnavailable,
                                format!("failed sending spim: {e}"),
                                true,
                            )
                        })?;
                    }
                    ProvisioningMsg::GiveEndProvisioningData { cpim } => {
                        let mut req_dict = Dictionary::new();
                        req_dict.insert("cpim".to_owned(), Value::String(cpim));
                        let mut root = Dictionary::new();
                        root.insert("Header".to_owned(), Value::Dictionary(Dictionary::new()));
                        root.insert("Request".to_owned(), Value::Dictionary(req_dict));
                        let resp = self
                            .post_apple_provisioning_plist(finish_url, client_info, state, &root)
                            .await?;
                        let ptm = resp.get("ptm").and_then(Value::as_string).ok_or_else(|| {
                            QlError::new(
                                ErrorCode::EnvAnisetteUnavailable,
                                "Apple endMachineProvisioning response missing ptm",
                                true,
                            )
                        })?;
                        let tk = resp.get("tk").and_then(Value::as_string).ok_or_else(|| {
                            QlError::new(
                                ErrorCode::EnvAnisetteUnavailable,
                                "Apple endMachineProvisioning response missing tk",
                                true,
                            )
                        })?;
                        let reply = serde_json::json!({ "ptm": ptm, "tk": tk }).to_string();
                        ws.send(Message::Text(reply.into())).await.map_err(|e| {
                            QlError::new(
                                ErrorCode::EnvAnisetteUnavailable,
                                format!("failed sending ptm/tk: {e}"),
                                true,
                            )
                        })?;
                    }
                    ProvisioningMsg::ProvisioningSuccess { adi_pb } => {
                        state.adi_pb = Some(adi_pb);
                        return Ok(());
                    }
                    ProvisioningMsg::Other => {}
                }
            }

            Err(remote_policy_error(
                "Anisette provisioning stopped before completion",
            ))
        })
        .await
        .map_err(|_| {
            QlError::new(
                ErrorCode::EnvAnisetteUnavailable,
                "Anisette provisioning timed out",
                true,
            )
        })?
    }

    async fn post_apple_provisioning_plist(
        &self,
        url: &str,
        client_info: &RemoteClientInfo,
        state: &AnisetteV3State,
        body: &Dictionary,
    ) -> Result<Dictionary, QlError> {
        let mut xml_buf = Vec::new();
        plist::to_writer_xml(&mut xml_buf, body).map_err(|e| {
            QlError::new(
                ErrorCode::Internal,
                format!("failed encoding provisioning plist: {e}"),
                false,
            )
        })?;

        let resp = self
            .apple_client
            .post(validate_apple_url(url)?)
            .header(CONTENT_TYPE, "text/xml")
            .header("Accept", "text/xml")
            .header("X-Mme-Client-Info", &client_info.client_info)
            .header("User-Agent", &client_info.user_agent)
            .header("X-Apple-I-MD-LU", state.md_lu_hex())
            .header("X-Mme-Device-Id", &state.device_id)
            .header("Connection", "close")
            .body(xml_buf)
            .send()
            .await
            .map_err(|e| {
                QlError::new(
                    ErrorCode::AppleGrandSlamUnavailable,
                    format!("Apple provisioning request failed: {e}"),
                    true,
                )
            })?;

        let status = resp.status();
        let text = read_response_text(resp, ErrorCode::AppleGrandSlamUnavailable).await?;
        if !status.is_success() {
            return Err(QlError::new(
                ErrorCode::AppleEdgeRejected,
                format!("Apple provisioning returned HTTP {}", status.as_u16()),
                status.as_u16() == 503,
            ));
        }

        let parsed: Dictionary = plist::from_bytes(text.as_bytes()).map_err(|e| {
            QlError::new(
                ErrorCode::AppleGrandSlamUnavailable,
                format!("invalid Apple provisioning plist: {e}"),
                false,
            )
        })?;
        parsed
            .get("Response")
            .and_then(Value::as_dictionary)
            .cloned()
            .ok_or_else(|| {
                QlError::new(
                    ErrorCode::AppleGrandSlamUnavailable,
                    "Apple provisioning plist missing Response dictionary",
                    false,
                )
            })
    }

    /// Fetches fresh OTP Anisette headers from `/v3/get_headers`.
    pub async fn fetch_headers(
        &self,
        base_url: &str,
        client_info: &RemoteClientInfo,
        state: &AnisetteV3State,
        sim_resync: Option<&str>,
    ) -> Result<AnisetteHeaders, QlError> {
        self.require_consent()?;
        let url = endpoint(base_url, "get_headers").map_err(remote_policy_error)?;
        let Some(adi_pb) = state.adi_pb.as_deref() else {
            return Err(QlError::new(
                ErrorCode::EnvAnisetteUnavailable,
                "Anisette state not provisioned yet",
                true,
            ));
        };
        let id_b64 = base64::engine::general_purpose::STANDARD.encode(&state.keychain_identifier);
        let mut payload = serde_json::json!({
            "identifier": id_b64,
            "adi_pb": adi_pb,
        });
        if let Some(sim) = sim_resync {
            payload["sim"] = serde_json::Value::String(sim.to_owned());
            payload["device_id"] = serde_json::Value::String(state.device_id.clone());
            payload["md_lu"] = serde_json::Value::String(state.md_lu_hex());
        }

        let resp = self
            .client
            .post(url)
            .header(CONTENT_TYPE, "application/json")
            .json(&payload)
            .send()
            .await
            .map_err(|e| {
                QlError::new(
                    ErrorCode::EnvAnisetteUnavailable,
                    format!("Anisette /v3/get_headers failed: {e}"),
                    true,
                )
            })?
            .error_for_status()
            .map_err(|e| {
                QlError::new(
                    ErrorCode::EnvAnisetteUnavailable,
                    format!("Anisette /v3/get_headers HTTP error: {e}"),
                    true,
                )
            })?;

        let body = read_response_body(resp, ErrorCode::EnvAnisetteUnavailable).await?;
        match serde_json::from_slice::<GetHeadersResp>(&body).map_err(|e| {
            QlError::new(
                ErrorCode::EnvAnisetteUnavailable,
                format!("invalid /v3/get_headers JSON: {e}"),
                true,
            )
        })? {
            GetHeadersResp::Ok {
                machine_id,
                one_time_password,
                routing_info,
            } => Ok(AnisetteHeaders {
                machine_id,
                one_time_password,
                routing_info,
                device_id: state.device_id.clone(),
                local_user_id: state.md_lu_hex(),
                client_time: Utc::now(),
                client_info: client_info.client_info.clone(),
                user_agent: client_info.user_agent.clone(),
                origin: AnisetteOrigin::Mac,
            }),
            GetHeadersResp::Err { message } => Err(anisette_service_error(&message)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProvisioningStep {
    Identifier,
    Start,
    Finish,
    Success,
    Done,
}

impl ProvisioningStep {
    fn advance(self, message: &ProvisioningMsg) -> Result<Self, QlError> {
        match (self, message) {
            (Self::Identifier, ProvisioningMsg::GiveIdentifier) => Ok(Self::Start),
            (Self::Start, ProvisioningMsg::GiveStartProvisioningData) => Ok(Self::Finish),
            (Self::Finish, ProvisioningMsg::GiveEndProvisioningData { .. }) => Ok(Self::Success),
            (Self::Success, ProvisioningMsg::ProvisioningSuccess { adi_pb })
                if !adi_pb.is_empty() =>
            {
                Ok(Self::Done)
            }
            _ => Err(remote_policy_error("Unexpected Anisette provisioning step")),
        }
    }
}

fn anisette_service_error(message: &str) -> QlError {
    let invalid_state = message
        .split(|ch: char| !ch.is_ascii_digit() && ch != '-')
        .any(|token| token == "-45061");
    let error = QlError::new(
        ErrorCode::EnvAnisetteUnavailable,
        "Anisette rejected the headers request",
        invalid_state,
    );
    if invalid_state {
        error.with_raw_code("-45061")
    } else {
        error
    }
}

fn remote_policy_error(error: impl std::fmt::Display) -> QlError {
    QlError::new(ErrorCode::EnvAnisetteUnavailable, error.to_string(), false)
}

#[async_trait]
impl AnisetteProvider for RemoteV3AnisetteProvider {
    fn name(&self) -> &str {
        "Remote Anisette v3"
    }

    fn origin(&self) -> AnisetteOrigin {
        AnisetteOrigin::Mac
    }

    async fn fetch_client_info(&self) -> Result<RemoteClientInfo, QlError> {
        let (_, info) = self.pick_working_server().await?;
        Ok(info)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn remote_provider_blocks_without_privacy_consent() {
        let provider = RemoteV3AnisetteProvider::with_defaults(false).unwrap();
        let err = provider.fetch_client_info().await.unwrap_err();
        assert_eq!(err.code, ErrorCode::EnvAnisetteUnavailable);
        assert!(err.message.contains("Settings"));
    }

    #[test]
    fn marks_only_the_exact_invalid_provisioning_code() {
        assert_eq!(
            anisette_service_error("status (-45061)")
                .raw_code
                .as_deref(),
            Some("-45061")
        );
        assert_eq!(anisette_service_error("status 502").raw_code, None);
        assert_eq!(anisette_service_error("status -450612").raw_code, None);
    }

    #[test]
    fn provisioning_accepts_each_step_once_in_order() {
        let id = ProvisioningMsg::GiveIdentifier;
        let start = ProvisioningMsg::GiveStartProvisioningData;
        let end = ProvisioningMsg::GiveEndProvisioningData {
            cpim: "fixture".to_owned(),
        };
        let success = ProvisioningMsg::ProvisioningSuccess {
            adi_pb: "fixture".to_owned(),
        };
        let step = ProvisioningStep::Identifier.advance(&id).unwrap();
        assert!(step.advance(&id).is_err());
        assert!(step.advance(&success).is_err());
        let step = step.advance(&start).unwrap();
        assert!(step.advance(&start).is_err());
        assert_eq!(
            step.advance(&end).unwrap().advance(&success).unwrap(),
            ProvisioningStep::Done
        );
    }

    #[test]
    fn anisette_state_generates_valid_md_lu_and_device_id() {
        let state = AnisetteV3State::generate();
        assert_eq!(state.keychain_identifier.len(), 16);
        assert_eq!(state.md_lu_hex().len(), 64);
        assert!(!state.is_provisioned());
    }
}
