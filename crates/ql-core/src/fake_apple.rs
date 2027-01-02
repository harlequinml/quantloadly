//! A local imitation of Apple Developer Services and of an iPhone.
//!
//! The server listens on 127.0.0.1 and keeps teams, devices, certificates, App IDs and App Groups
//! the way Apple does, so a missing or repeated request shows up as a failed or wrong installation.
//! Its profiles are signed by a chain with Apple's names under a root that only tests trust.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use plist::{Dictionary, Value};
use ql_device::ProgressCallback;
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    PublicKeyData, SignatureAlgorithm,
};
use std::process::Command;
use std::sync::{LazyLock, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::Notify;

pub(super) const TEAM: &str = "TEAMFAKE01";
pub(super) const PHONE: &str = "00008130-00FA4E0000000001";
pub(super) const SOURCE_ID: &str = "com.example.demo";

tokio::task_local! {
    static APPLE_PORT: u16;
}

/// Stands in for the production function of the same name.
pub(super) async fn developer_context(
    _: &StateStore,
    _: &AppSettings,
    session: AuthenticatedSession,
) -> Result<(HeaderMap, DeveloperClient), QlError> {
    let port = APPLE_PORT.try_with(|port| *port).map_err(|_| {
        QlError::new(
            ErrorCode::Internal,
            "a test tried to contact the real Apple",
            false,
        )
    })?;
    Ok((
        HeaderMap::new(),
        DeveloperClient::for_loopback(session, port)?,
    ))
}

/// Certificates with the names and roles that the profile check expects.
struct Authority {
    developer_ca: Issuer<'static, KeyPair>,
    /// The profile signer with its key, and the authority that issued it.
    profile_signer: String,
    profile_ca: String,
}

static AUTHORITY: LazyLock<Authority> = LazyLock::new(|| {
    let ca = |name: &str| {
        let mut params = CertificateParams::default();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.distinguished_name.push(DnType::CommonName, name);
        params
    };
    let root = Issuer::new(ca("Fake Apple Root CA"), KeyPair::generate().unwrap());
    let root_cert = ca("Fake Apple Root CA").self_signed(root.key()).unwrap();
    ql_sign::provision::trust_test_root(root_cert.der().as_ref()).unwrap();

    let profile_ca_params = ca("Apple iPhone Certification Authority");
    let profile_ca_key = KeyPair::generate().unwrap();
    let profile_ca = profile_ca_params.signed_by(&profile_ca_key, &root).unwrap();
    let mut signer = CertificateParams::default();
    signer
        .distinguished_name
        .push(DnType::OrganizationName, "Apple Inc.");
    signer.distinguished_name.push(
        DnType::CommonName,
        "Apple iPhone OS Provisioning Profile Signing",
    );
    let signer_key = KeyPair::generate().unwrap();
    let signer = signer
        .signed_by(&signer_key, &Issuer::new(profile_ca_params, profile_ca_key))
        .unwrap();
    Authority {
        developer_ca: Issuer::new(ca("Fake Developer CA"), KeyPair::generate().unwrap()),
        profile_signer: signer.pem() + &signer_key.serialize_pem(),
        profile_ca: profile_ca.pem(),
    }
});

/// The PKCS#1 public key of a 2048-bit RSA certificate request.
struct RequestedKey(Vec<u8>);

impl RequestedKey {
    fn from_csr(pem: &str) -> Self {
        // SubjectPublicKeyInfo header of every 2048-bit RSA key.
        const HEADER: [u8; 24] = [
            0x30, 0x82, 0x01, 0x22, 0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d,
            0x01, 0x01, 0x01, 0x05, 0x00, 0x03, 0x82, 0x01, 0x0f, 0x00,
        ];
        let text: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
        let der = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, text).unwrap();
        let start = der
            .windows(HEADER.len())
            .position(|window| window == HEADER)
            .expect("an RSA-2048 key in the request")
            + HEADER.len();
        Self(der[start..start + 270].to_vec())
    }
}

impl PublicKeyData for RequestedKey {
    fn der_bytes(&self) -> &[u8] {
        &self.0
    }

    fn algorithm(&self) -> &'static SignatureAlgorithm {
        &rcgen::PKCS_RSA_SHA256
    }
}

/// What the server does with a request, decided by a test.
pub(super) enum Answer {
    Normal,
    Refuse(i64, &'static str),
    /// Answers normally, but only once the signal arrives.
    After(Arc<Notify>),
}

type Script = Box<dyn Fn(&str) -> Answer + Send + Sync>;

#[derive(Default)]
pub(super) struct Records {
    pub(super) requests: Vec<String>,
    pub(super) devices: Vec<String>,
    pub(super) certificates: Vec<Vec<u8>>,
    /// Bundle ID to the App Groups assigned to it. The bundle ID also serves as Apple's own ID.
    pub(super) app_ids: BTreeMap<String, Vec<String>>,
    pub(super) groups: Vec<String>,
    /// Profiles of bundle IDs with this ending lack the requested App Groups, as Apple may issue
    /// them.
    pub(super) withhold_groups: Option<&'static str>,
}

#[derive(Default)]
pub(super) struct Apple {
    pub(super) records: Mutex<Records>,
    script: Mutex<Option<Script>>,
}

impl Apple {
    async fn serve(self: Arc<Self>, listener: tokio::net::TcpListener) {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let apple = Arc::clone(&self);
            tokio::spawn(async move { apple.answer(stream).await });
        }
    }

    async fn answer(&self, stream: tokio::net::TcpStream) -> std::io::Result<()> {
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).await?;
        let path = line.split(' ').nth(1).unwrap_or_default();
        let name = path.split('?').next().unwrap_or_default();
        let endpoint = name
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .trim_end_matches(".action")
            .to_owned();
        let (mut length, mut token) = (0, false);
        loop {
            line.clear();
            if reader.read_line(&mut line).await? <= 2 {
                break;
            }
            let (header, value) = line.split_once(':').unwrap_or_default();
            match header.to_ascii_lowercase().as_str() {
                "content-length" => length = value.trim().parse().unwrap(),
                "x-apple-gs-token" => token = value.trim() == "fake-xcode-token",
                _ => {}
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).await?;
        let body: Dictionary = plist::from_bytes(&body).unwrap();

        self.records.lock().unwrap().requests.push(endpoint.clone());
        let action = self
            .script
            .lock()
            .unwrap()
            .as_ref()
            .map_or(Answer::Normal, |script| script(&endpoint));
        let reply = match action {
            _ if !token => refusal(1100, "Your session has expired."),
            Answer::Refuse(code, message) => refusal(code, message),
            Answer::Normal => self.reply(&endpoint, &body),
            Answer::After(signal) => {
                signal.notified().await;
                self.reply(&endpoint, &body)
            }
        };
        let mut xml = Vec::new();
        plist::to_writer_xml(&mut xml, &reply).unwrap();
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            xml.len()
        );
        reader.get_mut().write_all(head.as_bytes()).await?;
        reader.get_mut().write_all(&xml).await
    }

    fn reply(&self, endpoint: &str, body: &Dictionary) -> Dictionary {
        let text = |key: &str| {
            body.get(key)
                .and_then(Value::as_string)
                .unwrap_or_default()
                .to_owned()
        };
        if endpoint != "listTeams" && text("teamId") != TEAM {
            return refusal(1000, "Unknown team.");
        }
        let mut records = self.records.lock().unwrap();
        let mut reply = Dictionary::new();
        let mut put = |key: &str, value: Value| reply.insert(key.to_owned(), value);
        match endpoint {
            "listTeams" => {
                let team = row([("teamId", TEAM.into()), ("name", "Test Team".into())]);
                put("teams", Value::Array(vec![team]));
            }
            "listDevices" => {
                let rows = records.devices.iter();
                let rows = rows.map(|udid| row([("deviceNumber", udid.clone().into())]));
                put("devices", Value::Array(rows.collect()));
            }
            "addDevice" => records.devices.push(text("deviceNumber")),
            "listAllDevelopmentCerts" => {
                let rows = records
                    .certificates
                    .iter()
                    .enumerate()
                    .map(|(serial, der)| {
                        row([
                            ("serialNumber", serial.to_string().into()),
                            ("certContent", Value::Data(der.clone())),
                        ])
                    });
                put("certificates", Value::Array(rows.collect()));
            }
            "submitDevelopmentCSR" => {
                let certificate = issue_certificate(&RequestedKey::from_csr(&text("csrContent")));
                records.certificates.push(certificate);
            }
            "listAppIds" => {
                let rows = records.app_ids.keys().map(|id| {
                    row([
                        ("identifier", id.clone().into()),
                        ("appIdId", id.clone().into()),
                    ])
                });
                put("appIds", Value::Array(rows.collect()));
                put("availableQuantity", quota(&records));
            }
            "addAppId" => {
                let id = text("identifier");
                if records.app_ids.insert(id.clone(), vec![]).is_some() {
                    return refusal(9401, "This App ID is already registered.");
                }
                put("appId", row([("appIdId", id.into())]));
                put("availableQuantity", quota(&records));
            }
            "listApplicationGroups" => {
                let rows = records.groups.iter().map(|name| group_row(name));
                put("applicationGroupList", Value::Array(rows.collect()));
            }
            "addApplicationGroup" => {
                records.groups.push(text("identifier"));
                put("applicationGroup", group_row(&text("identifier")));
            }
            "assignApplicationGroupToAppId" => {
                let groups = body["applicationGroups"].as_array().unwrap().iter();
                let groups = groups
                    .map(|id| id.as_string().unwrap().to_owned())
                    .collect();
                records.app_ids.insert(text("appIdId"), groups);
            }
            "downloadTeamProvisioningProfile" => {
                let profile = Value::Data(profile(&records, &text("appIdId")));
                put("provisioningProfile", row([("encodedProfile", profile)]));
            }
            _ => return refusal(9999, "The fake Apple does not know this request."),
        }
        reply.insert("resultCode".to_owned(), 0.into());
        reply
    }
}

fn row<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Dictionary(fields.map(|(k, v)| (k.to_owned(), v)).into_iter().collect())
}

fn group_row(name: &str) -> Value {
    row([
        ("identifier", name.into()),
        ("applicationGroup", name.into()),
    ])
}

fn quota(records: &Records) -> Value {
    Value::from(10 - i64::try_from(records.app_ids.len()).unwrap())
}

fn refusal(code: i64, message: &str) -> Dictionary {
    let mut reply = Dictionary::new();
    reply.insert("resultCode".to_owned(), code.into());
    reply.insert("userString".to_owned(), message.into());
    reply
}

pub(super) fn issue_certificate(key: &impl PublicKeyData) -> Vec<u8> {
    let mut params = CertificateParams::default();
    params.not_after = rcgen::date_time_ymd(2040, 1, 1);
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::CodeSigning];
    let name = &mut params.distinguished_name;
    name.push(DnType::CommonName, "Apple Development: Test");
    name.push(DnType::OrganizationalUnitName, TEAM);
    let certificate = params.signed_by(key, &AUTHORITY.developer_ca).unwrap();
    certificate.der().to_vec()
}

fn profile(records: &Records, bundle_id: &str) -> Vec<u8> {
    let strings = |list: &[String]| Value::Array(list.iter().cloned().map(Value::from).collect());
    let mut grants = Dictionary::new();
    let application = format!("{TEAM}.{bundle_id}");
    grants.insert("application-identifier".to_owned(), application.into());
    grants.insert(
        "com.apple.developer.team-identifier".to_owned(),
        TEAM.into(),
    );
    grants.insert("get-task-allow".to_owned(), true.into());
    let groups = &records.app_ids[bundle_id];
    let withheld = records
        .withhold_groups
        .is_some_and(|ending| bundle_id.ends_with(ending));
    if !groups.is_empty() && !withheld {
        grants.insert(
            "com.apple.security.application-groups".to_owned(),
            strings(groups),
        );
    }
    let certificates = records.certificates.iter().cloned().map(Value::Data);
    let expires = std::time::SystemTime::now() + std::time::Duration::from_secs(7 * 86_400);
    let content = row([
        ("UUID", Uuid::new_v4().to_string().into()),
        ("Name", bundle_id.into()),
        ("TeamIdentifier", strings(&[TEAM.to_owned()])),
        ("ExpirationDate", Value::Date(plist::Date::from(expires))),
        ("ProvisionedDevices", strings(&records.devices)),
        (
            "DeveloperCertificates",
            Value::Array(certificates.collect()),
        ),
        ("Entitlements", Value::Dictionary(grants)),
    ]);
    // OpenSSL embeds the certificates as they are. The Rust library encodes them again, which
    // breaks their signatures.
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name).display().to_string();
    let (input, signer, ca) = (path("content"), path("signer.pem"), path("ca.pem"));
    plist::to_file_xml(&input, &content).unwrap();
    std::fs::write(&signer, &AUTHORITY.profile_signer).unwrap();
    std::fs::write(&ca, &AUTHORITY.profile_ca).unwrap();
    let args = [
        "smime",
        "-sign",
        "-nodetach",
        "-binary",
        "-md",
        "sha384",
        "-outform",
        "DER",
        "-in",
        &input,
        "-signer",
        &signer,
        "-certfile",
        &ca,
    ];
    run("/usr/bin/openssl", &args).stdout
}

/// Where the fake iPhone fails. Each fault happens once.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Fault {
    /// After the first part of the file arrived.
    Upload(ErrorCode),
    /// After the whole file arrived, before installation. `JobCancelled` is the user's Stop.
    Finish(ErrorCode),
    /// After installation was requested.
    Install(ErrorCode),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Route {
    Streamed,
    Packed,
}

pub(super) struct Phone {
    pub(super) streaming: bool,
    pub(super) fault: Mutex<Option<Fault>>,
    cancel: CancellationToken,
    /// Signalled when the first part of a streamed file arrives.
    pub(super) receiving: Arc<Notify>,
    pub(super) attempts: Mutex<Vec<Route>>,
    pub(super) installed: Mutex<Vec<Vec<u8>>>,
    pub(super) packed_files: Mutex<Vec<PathBuf>>,
}

impl Phone {
    fn fail_at(&self, moment: fn(ErrorCode) -> Fault) -> Result<(), QlError> {
        let mut fault = self.fault.lock().unwrap();
        let Some(Fault::Upload(code) | Fault::Finish(code) | Fault::Install(code)) = *fault else {
            return Ok(());
        };
        if *fault != Some(moment(code)) {
            return Ok(());
        }
        *fault = None;
        if code == ErrorCode::JobCancelled {
            self.cancel.cancel();
        }
        Err(QlError::new(code, "fake iPhone fault", true))
    }

    fn install(&self, ipa: Vec<u8>, progress: &ProgressCallback) -> Result<(), QlError> {
        let report = |stage: &str, percent| {
            progress(InstallProgress {
                stage: stage.to_owned(),
                percent,
                message: format!("fake iPhone {stage}"),
            });
        };
        report("uploading", 100);
        report("installing", 50);
        self.fail_at(Fault::Install)?;
        self.installed.lock().unwrap().push(ipa);
        Ok(())
    }
}

#[async_trait::async_trait]
impl DeviceService for Phone {
    async fn list_devices(&self) -> Result<Vec<ql_device::DeviceSummary>, QlError> {
        Ok(vec![ql_device::DeviceSummary {
            udid: PHONE.to_owned(),
            name: "Fake iPhone".to_owned(),
            product_type: None,
            ios_version: None,
            architecture: None,
            connection: ql_device::ConnectionKind::Usb,
            paired: true,
            developer_mode_enabled: Some(true),
        }])
    }

    async fn install_signed_ipa(
        &self,
        udid: &str,
        ipa_path: &Path,
        _: usize,
        progress: ProgressCallback,
        cancel: CancellationToken,
    ) -> Result<(), QlError> {
        assert_eq!(udid, PHONE);
        self.attempts.lock().unwrap().push(Route::Packed);
        self.packed_files.lock().unwrap().push(ipa_path.to_owned());
        self.fail_at(Fault::Upload)?;
        if cancel.is_cancelled() {
            return Err(QlError::new(ErrorCode::JobCancelled, "cancelled", false));
        }
        self.install(std::fs::read(ipa_path).unwrap(), &progress)
    }

    fn supports_streaming_ipa(&self) -> bool {
        self.streaming
    }

    async fn install_streaming_ipa(
        &self,
        udid: &str,
        _: &str,
        _: u64,
        mut chunks: tokio::sync::mpsc::Receiver<UploadChunk>,
        progress: ProgressCallback,
        cancel: CancellationToken,
    ) -> Result<(), QlError> {
        assert_eq!(udid, PHONE);
        self.attempts.lock().unwrap().push(Route::Streamed);
        let mut ipa = Vec::new();
        loop {
            let chunk = tokio::select! {
                biased;
                () = cancel.cancelled() => None,
                chunk = chunks.recv() => chunk,
            };
            match chunk {
                Some(UploadChunk::Data(data)) => {
                    ipa.extend(data);
                    progress(InstallProgress {
                        stage: "uploading".to_owned(),
                        percent: 50,
                        message: "fake iPhone uploading".to_owned(),
                    });
                    self.receiving.notify_one();
                    self.fail_at(Fault::Upload)?;
                }
                Some(UploadChunk::Finish) => {
                    self.fail_at(Fault::Finish)?;
                    return self.install(ipa, &progress);
                }
                None => return Err(QlError::new(ErrorCode::JobCancelled, "aborted", false)),
            }
        }
    }

    async fn list_installed_apps(
        &self,
        _: &str,
    ) -> Result<Vec<ql_device::InstalledAppInfo>, QlError> {
        unreachable!("an installation does not list apps")
    }

    async fn export_pairing_file(&self, _: &str) -> Result<Vec<u8>, QlError> {
        unreachable!("an installation does not export the pairing file")
    }

    async fn inject_pairing_file(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: &[u8],
    ) -> Result<(), QlError> {
        unreachable!("an installation does not change the pairing file")
    }
}

pub(super) fn run(program: &str, args: &[&str]) -> std::process::Output {
    let output = Command::new(program).args(args).output().unwrap();
    assert!(
        output.status.success(),
        "{program} {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

/// An unsigned arm64 program, built once for all tests.
static EXECUTABLE: LazyLock<Vec<u8>> = LazyLock::new(|| {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name).display().to_string();
    std::fs::write(path("main.c"), "int main(void) { return 0; }\n").unwrap();
    let (source, output) = (path("main.c"), path("main"));
    run(
        "/usr/bin/clang",
        &[
            "-arch",
            "arm64",
            "-Wl,-no_adhoc_codesign",
            &source,
            "-o",
            &output,
        ],
    );
    std::fs::read(output).unwrap()
});

/// Made by OpenSSL because the production generator is slow in a debug build.
pub(super) static SIGNING_KEY: LazyLock<String> = LazyLock::new(new_key);

pub(super) fn new_key() -> String {
    let args = [
        "genpkey",
        "-algorithm",
        "RSA",
        "-pkeyopt",
        "rsa_keygen_bits:2048",
    ];
    String::from_utf8(run("/usr/bin/openssl", &args).stdout).unwrap()
}

/// The data folder of all running tests. The last of them removes it.
fn shared_support_dir() -> Arc<tempfile::TempDir> {
    static SHARED: Mutex<std::sync::Weak<tempfile::TempDir>> = Mutex::new(std::sync::Weak::new());
    let mut shared = SHARED.lock().unwrap();
    shared.upgrade().unwrap_or_else(|| {
        let dir = Arc::new(tempfile::tempdir().unwrap());
        ql_store::use_test_support_dir(dir.path());
        *shared = Arc::downgrade(&dir);
        dir
    })
}

/// A signed-in account of its own, a connected iPhone and an app with an extension.
pub(super) struct World {
    pub(super) apple_id: String,
    pub(super) apple: Arc<Apple>,
    pub(super) phone: Phone,
    pub(super) store: Arc<StateStore>,
    pub(super) cancel: CancellationToken,
    progress: Arc<Mutex<Vec<StageProgress>>>,
    port: u16,
    server: tokio::task::JoinHandle<()>,
    dir: tempfile::TempDir,
    pub(super) support: Arc<tempfile::TempDir>,
}

impl Drop for World {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl World {
    pub(super) async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let support = shared_support_dir();
        let apple_id = format!("{}@example.com", Uuid::new_v4().simple());
        let session = AuthenticatedSession {
            apple_id: apple_id.clone(),
            adsid: "fake-adsid".to_owned(),
            gs_idms_token: "fake-idms-token".to_owned(),
            xcode_token: "fake-xcode-token".to_owned(),
            client_info: "fake-client".to_owned(),
            user_agent: "fake-agent".to_owned(),
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let apple = Arc::new(Apple::default());
        let cancel = CancellationToken::new();
        let world = Self {
            server: tokio::spawn(Arc::clone(&apple).serve(listener)),
            apple,
            phone: Phone {
                streaming: true,
                fault: Mutex::default(),
                cancel: cancel.clone(),
                receiving: Arc::default(),
                attempts: Mutex::default(),
                installed: Mutex::default(),
                packed_files: Mutex::default(),
            },
            store: Arc::new(StateStore::open_in_memory().unwrap()),
            cancel,
            progress: Arc::default(),
            port,
            dir,
            support,
            apple_id,
        };
        world.set_secret(
            &format!("session:{}", world.apple_id),
            &serde_json::to_string(&session).unwrap(),
        );
        world.set_secret(&format!("devkey:{}:{TEAM}", world.apple_id), &SIGNING_KEY);
        world
    }

    pub(super) fn vault(&self) -> LocalVaultSecretStore {
        LocalVaultSecretStore::default_location().unwrap()
    }

    pub(super) fn set_secret(&self, account: &str, value: &str) {
        self.vault()
            .set_secret(
                KEYCHAIN_SERVICE,
                account,
                &SecretString::new(value.to_owned()),
            )
            .unwrap();
    }

    pub(super) fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// Decides the server's answers for the rest of the test.
    pub(super) fn script(&self, script: impl Fn(&str) -> Answer + Send + Sync + 'static) {
        *self.apple.script.lock().unwrap() = Some(Box::new(script));
    }

    pub(super) fn ipa(&self, version: &str) -> PathBuf {
        let root = self.path(&format!("source-{version}"));
        let app = root.join("Payload/Demo.app");
        let bundle = |dir: &Path, id: &str, name: &str, more: &str| {
            std::fs::create_dir_all(dir).unwrap();
            let info = format!(
                r#"<?xml version="1.0"?><plist version="1.0"><dict>
                <key>CFBundleIdentifier</key><string>{id}</string>
                <key>CFBundleExecutable</key><string>{name}</string>
                <key>CFBundleName</key><string>{name}</string>
                <key>CFBundleVersion</key><string>{version}</string>
                <key>CFBundleShortVersionString</key><string>{version}</string>
                <key>MinimumOSVersion</key><string>15.0</string>{more}
                </dict></plist>"#
            );
            std::fs::write(dir.join("Info.plist"), info).unwrap();
            std::fs::write(dir.join(name), &*EXECUTABLE).unwrap();
        };
        bundle(&app, SOURCE_ID, "Demo", "");
        bundle(
            &app.join("PlugIns/Widget.appex"),
            &format!("{SOURCE_ID}.widget"),
            "Widget",
            "<key>NSExtension</key><dict><key>NSExtensionPointIdentifier</key>\
             <string>com.apple.widgetkit-extension</string></dict>",
        );
        std::fs::write(app.join("Assets.car"), assets()).unwrap();
        let ipa = self.path(&format!("demo-{version}.ipa"));
        pack_ipa(&root, &ipa).unwrap();
        ipa
    }

    pub(super) fn request(&self, ipa_path: PathBuf) -> JobRequest {
        JobRequest {
            signing_mode: SigningMode::AppleIdSideload,
            apple_id: Some(self.apple_id.clone()),
            auto_refresh: true,
            dynamic_upload: true,
            ..JobRequest::signed_install(ipa_path, PHONE.to_owned(), 1)
        }
    }

    fn callback(&self) -> StageCallback {
        let progress = Arc::clone(&self.progress);
        Arc::new(move |stage| progress.lock().unwrap().push(stage))
    }

    async fn with_apple<T>(&self, job: impl Future<Output = T>) -> T {
        self.apple.records.lock().unwrap().requests.clear();
        self.progress.lock().unwrap().clear();
        tokio::time::timeout(
            std::time::Duration::from_secs(60),
            APPLE_PORT.scope(self.port, Box::pin(job)),
        )
        .await
        .expect("the job must not hang")
    }

    pub(super) async fn run(&self, req: JobRequest) -> Result<SideloadOutcome, QlError> {
        let job = run_sideload_job(
            req,
            &self.store,
            &self.phone,
            self.callback(),
            self.cancel.clone(),
        );
        self.with_apple(job).await
    }

    pub(super) async fn refresh_all(&self) -> usize {
        self.refresh_summary().await.refreshed
    }

    pub(super) async fn refresh_summary(&self) -> RefreshSummary {
        let settings = AppSettings {
            upload_chunk_mb: 1,
            ..AppSettings::default()
        };
        let plan = plan_refresh(&self.store, &settings, &self.phone, true, None)
            .await
            .unwrap();
        let job = execute_refresh(
            &self.store,
            &settings,
            &self.phone,
            self.callback(),
            self.cancel.clone(),
            plan,
        );
        self.with_apple(job).await.unwrap()
    }

    /// Requests of the last job, in order.
    pub(super) fn requests(&self) -> Vec<String> {
        self.apple.records.lock().unwrap().requests.clone()
    }

    /// Stages and percentages of the last job, without repetitions.
    pub(super) fn stages(&self) -> Vec<(String, u8)> {
        let progress = self.progress.lock().unwrap();
        let mut stages: Vec<_> = progress
            .iter()
            .map(|p| (p.stage.clone(), p.percent))
            .collect();
        stages.dedup();
        stages
    }

    pub(super) fn last_message(&self) -> StageProgress {
        self.progress.lock().unwrap().last().unwrap().clone()
    }

    /// Unpacks the app that the iPhone holds now.
    pub(super) fn installed_app(&self) -> PathBuf {
        let ipa = self.path("installed.ipa");
        let bytes = self.phone.installed.lock().unwrap().last().unwrap().clone();
        std::fs::write(&ipa, bytes).unwrap();
        self.unpack(&ipa)
    }

    pub(super) fn unpack(&self, ipa: &Path) -> PathBuf {
        unpack_ipa_safe(ipa, &self.path(&format!("unpacked-{}", Uuid::new_v4()))).unwrap()
    }

    pub(super) fn history(&self) -> Vec<String> {
        let history = self.store.history().unwrap();
        history.into_iter().map(|entry| entry.outcome).collect()
    }
}

/// Three megabytes that do not compress, so that several parts are sent before signing ends.
pub(super) fn assets() -> Vec<u8> {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    std::iter::repeat_with(|| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state.to_le_bytes()
    })
    .take(3 * 128 * 1024)
    .flatten()
    .collect()
}

/// Checks the signature, the sealed files and the certificate of one bundle, and returns its
/// entitlements.
pub(super) fn verified_entitlements(bundle: &Path, executable: &str) -> Dictionary {
    use apple_codesign::{CodeSigningSlot, MachFile, verify_macho_data};

    let program = std::fs::read(bundle.join(executable)).unwrap();
    let problems = verify_macho_data(&program);
    assert!(problems.is_empty(), "{problems:?}");
    let file = MachFile::parse(&program).unwrap();
    let signature = file
        .nth_macho(0)
        .unwrap()
        .code_signature()
        .unwrap()
        .unwrap();
    let directory = signature.code_directory().unwrap().unwrap();
    for (slot, name) in [
        (CodeSigningSlot::Info, "Info.plist"),
        (CodeSigningSlot::ResourceDir, "_CodeSignature/CodeResources"),
    ] {
        let sealed = &directory.slot_digest(slot).unwrap().data;
        assert_eq!(**sealed, *sha256(&bundle.join(name)), "{name}");
    }
    let seal: Dictionary = plist::from_file(bundle.join("_CodeSignature/CodeResources")).unwrap();
    let sealed = seal["files2"].as_dictionary().unwrap();
    for entry in walkdir::WalkDir::new(bundle) {
        let entry = entry.unwrap();
        let name = entry.path().strip_prefix(bundle).unwrap();
        let name = name.to_str().unwrap();
        let separate = ["Info.plist", "PkgInfo", executable].contains(&name)
            || name.starts_with("_CodeSignature/")
            || name.starts_with("PlugIns/");
        if entry.file_type().is_file() && !separate {
            let digest = sealed[name].as_dictionary().unwrap()["hash2"].as_data();
            assert_eq!(digest.unwrap(), sha256(entry.path()), "{name}");
        }
    }
    let entitlements = signature.entitlements().unwrap().unwrap();
    plist::from_bytes(entitlements.as_str().as_bytes()).unwrap()
}

fn sha256(path: &Path) -> Vec<u8> {
    Sha256::digest(std::fs::read(path).unwrap()).to_vec()
}
