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
use ql_apple::gsa::{CLIENT_APP_NAME, CLIENT_SERIAL_NUMBER, check_gsa_status};
use ql_apple::profile::{
    ProtocolProfile, apple_http_builder, read_response_body, read_response_text, validate_apple_url,
};
use ql_types::{ErrorCode, QlError};
use remote_url::{PublicDns, endpoint_with_policy, resolve_addresses, validate_url_with_policy};
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderValue};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_tungstenite::tungstenite::{Message, protocol::WebSocketConfig};
use tokio_tungstenite::{WebSocketStream, client_async_tls_with_config, client_async_with_config};
use tracing::warn;
use uuid::Uuid;
use zeroize::{Zeroize, ZeroizeOnDrop};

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
    pub origin: Option<AnisetteOrigin>,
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
#[derive(Clone, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
pub struct AnisetteV3State {
    pub keychain_identifier: Vec<u8>,
    pub device_id: String,
    pub adi_pb: Option<String>,
    /// Client identity that Apple saw during provisioning. Absent in states saved by 1.2.4
    /// and earlier.
    #[serde(default)]
    pub client_info: Option<String>,
}

impl std::fmt::Debug for AnisetteV3State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AnisetteV3State")
            .field("keychain_identifier", &"[redacted]")
            .field("device_id", &ql_types::redact_identifier(&self.device_id))
            .field("adi_pb", &self.adi_pb.as_ref().map(|_| "[redacted]"))
            .finish()
    }
}

impl AnisetteV3State {
    #[must_use]
    pub fn generate() -> Self {
        let id: [u8; 16] = rand::random();
        Self {
            keychain_identifier: id.to_vec(),
            // Other Anisette v3 clients derive the device ID from the identifier too.
            device_id: Uuid::from_bytes(id).to_string().to_uppercase(),
            adi_pb: None,
            client_info: None,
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

    /// Whether this machine was provisioned under `client_info`. Apple refuses a login whose
    /// claimed Mac differs from the provisioned one.
    #[must_use]
    pub fn is_provisioned_as(&self, client_info: &RemoteClientInfo) -> bool {
        self.is_provisioned() && self.client_info.as_ref() == Some(&client_info.client_info)
    }
}

/// Fresh Anisette headers returned by a provider.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
pub struct AnisetteHeaders {
    pub machine_id: String,
    pub one_time_password: String,
    pub routing_info: String,
    pub device_id: String,
    pub local_user_id: String,
    #[zeroize(skip)]
    pub client_time: DateTime<Utc>,
    pub client_info: String,
    pub user_agent: String,
    #[zeroize(skip)]
    pub origin: AnisetteOrigin,
}

impl std::fmt::Debug for AnisetteHeaders {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AnisetteHeaders")
            .field("machine_id", &"[redacted]")
            .field("one_time_password", &"[redacted]")
            .field("routing_info", &self.routing_info)
            .field("device_id", &ql_types::redact_identifier(&self.device_id))
            .field(
                "local_user_id",
                &ql_types::redact_identifier(&self.local_user_id),
            )
            .field("client_time", &self.client_time)
            .field("client_info", &self.client_info)
            .field("user_agent", &self.user_agent)
            .field("origin", &self.origin)
            .finish()
    }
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
        d.insert("capp".to_owned(), Value::String(CLIENT_APP_NAME.to_owned()));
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
    allow_custom_local: bool,
    client: reqwest::Client,
    apple_client: reqwest::Client,
}

impl RemoteV3AnisetteProvider {
    pub fn new(servers: Vec<String>, consent_accepted: bool) -> Result<Self, QlError> {
        Self::new_with_options(servers, consent_accepted, false)
    }

    pub fn new_with_options(
        servers: Vec<String>,
        consent_accepted: bool,
        allow_custom_local: bool,
    ) -> Result<Self, QlError> {
        for server in &servers {
            validate_url_with_policy(server, allow_custom_local).map_err(remote_policy_error)?;
        }
        let mut builder = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(15))
            .http1_title_case_headers();
        if !allow_custom_local {
            builder = builder
                .https_only(true)
                .dns_resolver(std::sync::Arc::new(PublicDns));
        }
        let client = builder.build().map_err(|e| {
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
            allow_custom_local,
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
        let url = endpoint_with_policy(base_url, "client_info", self.allow_custom_local)
            .map_err(remote_policy_error)?;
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
        let info = serde_json::from_slice::<RemoteClientInfo>(&body).map_err(|e| {
            QlError::new(
                ErrorCode::EnvAnisetteUnavailable,
                format!("invalid /v3/client_info JSON from {base_url}: {e}"),
                true,
            )
        })?;
        effective_identity(info, ProtocolProfile::active()?)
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
        let mut ws_url =
            endpoint_with_policy(base_url, "provisioning_session", self.allow_custom_local)
                .map_err(remote_policy_error)?;
        let use_tls = ws_url.scheme() == "https";
        let port = ws_url
            .port_or_known_default()
            .unwrap_or(if use_tls { 443 } else { 80 });
        ws_url
            .set_scheme(if use_tls { "wss" } else { "ws" })
            .map_err(|_| remote_policy_error("invalid Anisette WebSocket URL"))?;

        tokio::time::timeout(Duration::from_secs(45), async {
            let host = ws_url
                .host_str()
                .ok_or_else(|| remote_policy_error("missing Anisette host"))?;
            let addresses =
                resolve_addresses(host.trim_matches(['[', ']']), port, self.allow_custom_local)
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
            if use_tls {
                let (ws, _) =
                    client_async_tls_with_config(ws_url.as_str(), stream, Some(config), None)
                        .await
                        .map_err(|e| {
                            QlError::new(
                                ErrorCode::EnvAnisetteUnavailable,
                                format!("Anisette WebSocket handshake failed: {e}"),
                                true,
                            )
                        })?;
                self.drive_provisioning_ws(ws, client_info, start_url, finish_url, state)
                    .await
            } else {
                let (ws, _) = client_async_with_config(ws_url.as_str(), stream, Some(config))
                    .await
                    .map_err(|e| {
                        QlError::new(
                            ErrorCode::EnvAnisetteUnavailable,
                            format!("Anisette WebSocket handshake failed: {e}"),
                            true,
                        )
                    })?;
                self.drive_provisioning_ws(ws, client_info, start_url, finish_url, state)
                    .await
            }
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

    async fn drive_provisioning_ws<S>(
        &self,
        mut ws: WebSocketStream<S>,
        client_info: &RemoteClientInfo,
        start_url: &str,
        finish_url: &str,
        state: &mut AnisetteV3State,
    ) -> Result<(), QlError>
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        let mut next = ProvisioningStep::Identifier;
        let mut protocol_messages = 0usize;
        let mut total_frames = 0usize;
        while protocol_messages < 12 && total_frames < 64 {
            let Some(frame) = ws.next().await else { break };
            total_frames += 1;
            let msg = frame.map_err(|e| {
                QlError::new(
                    ErrorCode::EnvAnisetteUnavailable,
                    format!("Anisette WebSocket error: {e}"),
                    true,
                )
            })?;
            let text = match msg {
                Message::Text(t) => t.to_string(),
                Message::Ping(payload) => {
                    ws.send(Message::Pong(payload)).await.map_err(|e| {
                        QlError::new(
                            ErrorCode::EnvAnisetteUnavailable,
                            format!("failed responding to Anisette ping: {e}"),
                            true,
                        )
                    })?;
                    continue;
                }
                Message::Pong(_) => continue,
                Message::Close(_) => {
                    return Err(QlError::new(
                        ErrorCode::EnvAnisetteUnavailable,
                        "Anisette provisioning WebSocket closed unexpectedly",
                        true,
                    ));
                }
                _ => continue,
            };
            protocol_messages += 1;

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
                    let spim = resp.get("spim").and_then(Value::as_string).ok_or_else(|| {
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
                    state.client_info = Some(client_info.client_info.clone());
                    return Ok(());
                }
                ProvisioningMsg::Other => {}
            }
        }

        Err(remote_policy_error(
            "Anisette provisioning stopped before completion",
        ))
    }

    async fn post_apple_provisioning_plist(
        &self,
        url: &str,
        client_info: &RemoteClientInfo,
        state: &AnisetteV3State,
        body: &Dictionary,
    ) -> Result<Dictionary, QlError> {
        let _ = validate_apple_url(url)?;
        self.post_apple_provisioning_plist_at(url, client_info, state, body)
            .await
    }

    async fn post_apple_provisioning_plist_at(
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
            .post(url)
            .header(CONTENT_TYPE, "text/xml")
            .header("Accept", "text/xml")
            .header("X-Mme-Client-Info", &client_info.client_info)
            .header("User-Agent", &client_info.user_agent)
            .header("X-Apple-I-MD-LU", state.md_lu_hex())
            .header("X-Mme-Device-Id", &state.device_id)
            .header("X-Apple-I-SRL-NO", CLIENT_SERIAL_NUMBER)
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
        if status.is_server_error() {
            return Err(QlError::new(
                ErrorCode::EnvAnisetteUnavailable,
                format!("Apple provisioning returned HTTP {}", status.as_u16()),
                true,
            ));
        }
        if !status.is_success() {
            return Err(QlError::new(
                ErrorCode::AppleEdgeRejected,
                format!("Apple provisioning returned HTTP {}", status.as_u16()),
                false,
            )
            .with_raw_code(format!("HTTP_{}", status.as_u16())));
        }

        let parsed: Dictionary = plist::from_bytes(text.as_bytes()).map_err(|e| {
            QlError::new(
                ErrorCode::AppleGrandSlamUnavailable,
                format!("invalid Apple provisioning plist: {e}"),
                false,
            )
        })?;
        let response = parsed
            .get("Response")
            .and_then(Value::as_dictionary)
            .cloned()
            .ok_or_else(|| {
                QlError::new(
                    ErrorCode::AppleGrandSlamUnavailable,
                    "Apple provisioning plist missing Response dictionary",
                    false,
                )
            })?;
        check_gsa_status(&response)?;
        Ok(response)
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
        let url = endpoint_with_policy(base_url, "get_headers", self.allow_custom_local)
            .map_err(remote_policy_error)?;
        self.fetch_headers_at(url.as_str(), client_info, state, sim_resync)
            .await
    }

    async fn fetch_headers_at(
        &self,
        url: &str,
        client_info: &RemoteClientInfo,
        state: &AnisetteV3State,
        sim_resync: Option<&str>,
    ) -> Result<AnisetteHeaders, QlError> {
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
            })?;

        let status = resp.status();
        let body = read_response_body(resp, ErrorCode::EnvAnisetteUnavailable).await?;
        match serde_json::from_slice::<GetHeadersResp>(&body) {
            Ok(GetHeadersResp::Ok {
                machine_id,
                one_time_password,
                routing_info,
            }) if status.is_success() => Ok(AnisetteHeaders {
                machine_id,
                one_time_password,
                routing_info,
                device_id: state.device_id.clone(),
                local_user_id: state.md_lu_hex(),
                client_time: Utc::now(),
                client_info: client_info.client_info.clone(),
                user_agent: client_info.user_agent.clone(),
                origin: AnisetteOrigin::advertised(
                    &client_info.client_info,
                    &client_info.user_agent,
                ),
            }),
            Ok(GetHeadersResp::Err { message }) => Err(anisette_service_error(&message)),
            Ok(GetHeadersResp::Ok { .. }) => Err(QlError::new(
                ErrorCode::EnvAnisetteUnavailable,
                format!("Anisette /v3/get_headers HTTP error {}", status.as_u16()),
                true,
            )),
            Err(e) => {
                if !status.is_success() {
                    return Err(QlError::new(
                        ErrorCode::EnvAnisetteUnavailable,
                        format!("Anisette /v3/get_headers HTTP error {}", status.as_u16()),
                        true,
                    ));
                }
                Err(QlError::new(
                    ErrorCode::EnvAnisetteUnavailable,
                    format!("invalid /v3/get_headers JSON: {e}"),
                    true,
                ))
            }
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

/// Chooses the client identity for requests to Apple.
///
/// Public Mac servers advertise a fixed identity that Apple may already refuse, so the protocol
/// profile decides it. Values from Android and Windows servers are kept, and an Android server
/// that sends only one of them gets the other from the profile.
fn effective_identity(
    mut info: RemoteClientInfo,
    profile: ProtocolProfile,
) -> Result<RemoteClientInfo, QlError> {
    if info.client_info.trim().is_empty() && info.user_agent.trim().is_empty() {
        return Err(remote_policy_error(
            "Anisette provider omitted the client identity",
        ));
    }
    match AnisetteOrigin::advertised(&info.client_info, &info.user_agent) {
        AnisetteOrigin::Mac => {
            info.client_info = profile.mac_client_info;
            info.user_agent = profile.mac_user_agent;
        }
        AnisetteOrigin::Android => {
            if info.client_info.trim().is_empty() {
                info.client_info = profile.android_client_info;
            }
            if info.user_agent.trim().is_empty() {
                info.user_agent = profile.android_user_agent;
            }
        }
        AnisetteOrigin::Windows => {}
    }
    Ok(info)
}

fn remote_policy_error(error: impl std::fmt::Display) -> QlError {
    QlError::new(ErrorCode::EnvAnisetteUnavailable, error.to_string(), false)
}

#[async_trait]
impl AnisetteProvider for RemoteV3AnisetteProvider {
    fn name(&self) -> &str {
        "Remote Anisette v3"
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
    fn mac_servers_use_the_profile_identity_and_others_keep_their_own() {
        let info = |client: &str, agent: &str| RemoteClientInfo {
            client_info: client.to_owned(),
            user_agent: agent.to_owned(),
        };
        let profile = ProtocolProfile::compiled_default().unwrap();
        let effective = |info| effective_identity(info, profile.clone());
        for stale in [
            info("<Mac15,7> <macOS;27.0;26A5378j>", "akd/1.0"),
            info("", "akd/1.0"),
            info("<MacBookPro13,3> <Mac OS X;10.12.6;16G29>", ""),
        ] {
            let used = effective(stale).unwrap();
            assert_eq!(used.client_info, profile.mac_client_info);
            assert_eq!(used.user_agent, profile.mac_user_agent);
        }
        let windows = info("<PC> <Windows;6.2>", "");
        assert_eq!(effective(windows.clone()).unwrap(), windows);
        let android = effective(info("<Phone> <Android;8>", "")).unwrap();
        assert_eq!(android.client_info, "<Phone> <Android;8>");
        assert_eq!(android.user_agent, profile.android_user_agent);
        assert!(effective(info(" ", "")).is_err());
    }

    #[test]
    fn a_state_belongs_to_the_identity_it_was_provisioned_with() {
        let info = |client: &str| RemoteClientInfo {
            client_info: client.to_owned(),
            user_agent: "ua".to_owned(),
        };
        // Saved by 1.2.4 and earlier, without the identity.
        let mut state: AnisetteV3State = serde_json::from_value(serde_json::json!({
            "keychain_identifier": [1, 2],
            "device_id": "fixture",
            "adi_pb": "fixture",
        }))
        .unwrap();
        assert!(state.is_provisioned());
        assert!(!state.is_provisioned_as(&info("new")));
        state.client_info = Some("new".to_owned());
        assert!(state.is_provisioned_as(&info("new")));
        assert!(!state.is_provisioned_as(&info("newer")));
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

    #[tokio::test]
    async fn loopback_ws_rejects_repeated_identifier_before_apple_requests() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            let request = Message::Text(r#"{"result":"GiveIdentifier"}"#.into());
            ws.send(request.clone()).await.unwrap();
            let response = ws.next().await.unwrap().unwrap().into_text().unwrap();
            let json: serde_json::Value = serde_json::from_str(&response).unwrap();
            assert!(json["identifier"].is_string());
            ws.send(request).await.unwrap();
        });
        let provider = RemoteV3AnisetteProvider::with_defaults(true).unwrap();
        let mut state = AnisetteV3State::generate();
        let info = RemoteClientInfo {
            client_info: "fixture".into(),
            user_agent: "test".into(),
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
            let (ws, _) = client_async_with_config(format!("ws://{addr}/"), stream, None)
                .await
                .unwrap();
            assert!(
                provider
                    .drive_provisioning_ws(ws, &info, "", "", &mut state)
                    .await
                    .is_err()
            );
            server.await.unwrap();
        })
        .await
        .unwrap();
        assert!(!state.is_provisioned());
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
        assert_eq!(
            state.device_id.replace('-', "").to_lowercase(),
            hex::encode(&state.keychain_identifier)
        );
        assert_eq!(state.md_lu_hex().len(), 64);
        assert!(!state.is_provisioned());

        let state_debug = format!("{state:?}");
        assert!(!state_debug.contains(&hex::encode(&state.keychain_identifier)));

        let headers = AnisetteHeaders {
            machine_id: "secret-machine".to_owned(),
            one_time_password: "secret-otp".to_owned(),
            routing_info: "1".to_owned(),
            device_id: "DEVICE-1234-5678".to_owned(),
            local_user_id: "0123456789abcdef".to_owned(),
            client_time: Utc::now(),
            client_info: "ci".to_owned(),
            user_agent: "ua".to_owned(),
            origin: AnisetteOrigin::Mac,
        };
        let cpd = headers.to_cpd();
        assert_eq!(cpd["capp"].as_string(), Some(CLIENT_APP_NAME));
        assert!(!cpd.contains_key("X-Apple-I-SRL-NO"));
        let hdr_debug = format!("{headers:?}");
        assert!(!hdr_debug.contains("secret-machine"));
        assert!(!hdr_debug.contains("secret-otp"));
    }

    #[tokio::test]
    async fn fetch_headers_parses_45061_on_http_400_and_provisioning_checks_status() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            // 1. /v3/get_headers returning HTTP 400 with -45061
            {
                let (stream, _) = listener.accept().await.unwrap();
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                while reader.read_line(&mut line).await.unwrap() > 0 {
                    if line == "\r\n" {
                        break;
                    }
                    line.clear();
                }
                let body = r#"{"message":"Provisioning error (-45061)"}"#;
                let resp = format!(
                    "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                reader.get_mut().write_all(resp.as_bytes()).await.unwrap();
            }
            // 2. provisioning plist returning Status.ec = -22421
            {
                let (stream, _) = listener.accept().await.unwrap();
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                let mut serial = None;
                while reader.read_line(&mut line).await.unwrap() > 0 {
                    if line == "\r\n" {
                        break;
                    }
                    if let Some((name, value)) = line.split_once(':')
                        && name.eq_ignore_ascii_case("X-Apple-I-SRL-NO")
                    {
                        serial = Some(value.trim().to_owned());
                    }
                    line.clear();
                }
                assert_eq!(serial.as_deref(), Some(CLIENT_SERIAL_NUMBER));
                let body = r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>Response</key><dict><key>Status</key><dict><key>ec</key><integer>-22421</integer><key>em</key><string>Anisette error</string></dict></dict></dict></plist>"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                reader.get_mut().write_all(resp.as_bytes()).await.unwrap();
            }
            // 3. provisioning plist HTTP 500 -> EnvAnisetteUnavailable retryable
            {
                let (stream, _) = listener.accept().await.unwrap();
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                while reader.read_line(&mut line).await.unwrap() > 0 {
                    if line == "\r\n" {
                        break;
                    }
                    line.clear();
                }
                let resp = "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                reader.get_mut().write_all(resp.as_bytes()).await.unwrap();
            }
        });

        let provider = RemoteV3AnisetteProvider {
            servers: vec![],
            consent_accepted: true,
            allow_custom_local: false,
            client: reqwest::Client::builder().no_proxy().build().unwrap(),
            apple_client: apple_http_builder()
                .https_only(false)
                .no_proxy()
                .build()
                .unwrap(),
        };
        let mut state = AnisetteV3State::generate();
        state.adi_pb = Some("stub".to_owned());
        let ci = RemoteClientInfo {
            client_info: "ci".to_owned(),
            user_agent: "ua".to_owned(),
        };

        let err = provider
            .fetch_headers_at(&format!("http://{addr}/v3/get_headers"), &ci, &state, None)
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::EnvAnisetteUnavailable);
        assert_eq!(err.raw_code.as_deref(), Some("-45061"));
        assert!(err.retryable);

        let prov_err = provider
            .post_apple_provisioning_plist_at(
                &format!("http://{addr}/start"),
                &ci,
                &state,
                &Dictionary::new(),
            )
            .await
            .unwrap_err();
        assert_eq!(prov_err.code, ErrorCode::EnvAnisetteUnavailable);
        assert!(prov_err.retryable);

        let http500_err = provider
            .post_apple_provisioning_plist_at(
                &format!("http://{addr}/start"),
                &ci,
                &state,
                &Dictionary::new(),
            )
            .await
            .unwrap_err();
        assert_eq!(http500_err.code, ErrorCode::EnvAnisetteUnavailable);
        assert!(http500_err.retryable);

        server.await.unwrap();
    }
}
