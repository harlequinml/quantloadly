use super::*;
use proptest::prelude::*;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

proptest! {
    #[test]
    fn json_rpc_id_preserves_presence(
        id in proptest::option::of(prop_oneof![
            Just(Value::Null),
            any::<i64>().prop_map(Value::from),
            any::<String>().prop_map(Value::from),
        ]),
    ) {
        let mut message = json!({"jsonrpc": "2.0", "method": "daemon.hello"});
        if let Some(id) = &id {
            message["id"] = id.clone();
        }
        let req: RpcRequest = serde_json::from_value(message).unwrap();
        prop_assert_eq!(req.id, id);
    }

    #[test]
    fn request_size_limit_matches_payload_length(
        offset in -4isize..=4,
        ending in prop_oneof![Just(b"\n".as_slice()), Just(b"\r\n".as_slice()), Just(b"".as_slice())],
        reader_capacity in 1024usize..32000,
    ) {
        let payload_len = MAX_REQUEST_BYTES.checked_add_signed(offset).unwrap();
        let mut wire = vec![b'a'; payload_len];
        wire.extend_from_slice(ending);
        let mut buf = Vec::new();
        let result = tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(
            read_request_frame(&mut BufReader::with_capacity(reader_capacity, wire.as_slice()), &mut buf),
        );
        if payload_len <= MAX_REQUEST_BYTES {
            prop_assert_eq!(result.unwrap(), wire.len());
            prop_assert_eq!(buf.as_slice(), &wire[..payload_len]);
        } else {
            prop_assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
        }
        prop_assert!(buf.len() <= MAX_REQUEST_BYTES + 2);
    }

    #[test]
    fn job_admission_matches_the_shared_capacity(
        operations in proptest::collection::vec(proptest::option::of(0usize..64), 0..96),
    ) {
        tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async {
            let store = Arc::new(ql_store::StateStore::open_in_memory().unwrap());
            let state = ServerState::new("fixture", "test".to_owned(), store);
            let mut expected = std::collections::HashSet::new();
            let mut next_id = 0;
            for operation in operations {
                if let Some(id) = operation {
                    expected.remove(&id);
                    state.lock_jobs().remove(&id.to_string());
                } else {
                    let result = state.register_job(&next_id.to_string());
                    let admitted = expected.len() < MAX_ACTIVE_JOBS;
                    prop_assert_eq!(result.is_ok(), admitted);
                    if admitted {
                        expected.insert(next_id);
                    } else {
                        prop_assert!(result.unwrap_err().retryable);
                    }
                    next_id += 1;
                }
                prop_assert_eq!(state.lock_jobs().len(), expected.len());
            }
            Ok(())
        })?;
    }
}

#[tokio::test]
async fn enforces_a_shared_background_job_limit() {
    let store = Arc::new(ql_store::StateStore::open_in_memory().unwrap());
    let state = ServerState::new("fixture", "test".to_owned(), store);
    for id in 0..MAX_ACTIVE_JOBS {
        state.register_job(&id.to_string()).unwrap();
    }
    assert!(state.register_job("over-budget").unwrap_err().retryable);
    state.lock_jobs().remove("0");
    assert!(state.register_job("new").is_ok());
}

#[tokio::test]
async fn connection_eof_closes_writer_with_a_quiet_background_task() {
    let store = Arc::new(ql_store::StateStore::open_in_memory().unwrap());
    let state = Arc::new(ServerState::new("fixture", "test".to_owned(), store));
    let (client, server) = tokio::io::duplex(8192);
    let (reader, writer) = tokio::io::split(server);
    let connection = tokio::spawn(handle_connection(reader, writer, Arc::clone(&state)));
    let mut client = BufReader::new(client);
    client.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"spike.streamDemo\",\"params\":{\"steps\":100,\"step_delay_ms\":2000}}\n")
            .await.unwrap();
    let mut response = String::new();
    client.read_line(&mut response).await.unwrap();
    assert!(serde_json::from_str::<Value>(&response).unwrap()["result"]["job_id"].is_string());
    drop(client);
    tokio::time::timeout(Duration::from_secs(1), connection)
        .await
        .unwrap()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(1), async {
        while !state.lock_jobs().is_empty() {
            state.activity_notify.notified().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn settings_get_surfaces_corrupt_config_instead_of_defaults() {
    let store = Arc::new(ql_store::StateStore::open_in_memory().unwrap());
    store
        .set_setting("app_settings", &serde_json::json!(42))
        .unwrap();
    let state = Arc::new(ServerState::new("fixture", "test".to_owned(), store));
    let (tx, _rx) = mpsc::channel(1);
    let response = dispatch_request(
        RpcRequest {
            jsonrpc: "2.0".to_owned(),
            id: Some(json!(1)),
            method: "settings.get".to_owned(),
            params: Value::Null,
        },
        state,
        tx,
    )
    .await
    .unwrap();
    let error = response.error.unwrap();
    assert_eq!(error.code, -32030);
    let data = error.data.unwrap();
    assert_eq!(data.code, ErrorCode::ConfigInvalid);
    assert!(data.message.contains("app_settings"));
}

#[tokio::test]
async fn a_refused_or_repeated_job_leaves_no_slot_or_status_behind() {
    let store = Arc::new(ql_store::StateStore::open_in_memory().unwrap());
    let state = Arc::new(ServerState::new("fixture", "test".to_owned(), store));
    for index in 0..MAX_ACTIVE_JOBS {
        state.register_job(&index.to_string()).unwrap();
    }
    let refused = state.register_tracked_job("late").await;
    assert!(refused.is_err_and(|error| error.retryable));
    assert!(
        state
            .store
            .job_status::<JobStatus>("late")
            .unwrap()
            .is_none()
    );

    state.lock_jobs().remove("0");
    let slot = state.register_tracked_job("late").await.unwrap();
    assert!(slot.is_some());
    assert!(state.register_tracked_job("late").await.unwrap().is_none());
    assert!(state.lock_jobs().contains_key("late"));

    drop(slot);
    assert!(!state.lock_jobs().contains_key("late"));
    // The saved status outlives the job, so its ID still counts as used.
    assert!(state.register_tracked_job("late").await.unwrap().is_none());
    assert!(!state.lock_jobs().contains_key("late"));
}

#[test]
fn response_preserves_domain_error_metadata() {
    let error =
        QlError::new(ErrorCode::AppleGrandSlamUnavailable, "fixture", true).with_raw_code("503");
    let response = domain_error_response(json!(1), -32040, error.clone());
    assert_eq!(response.error.and_then(|rpc| rpc.data), Some(error));
}

#[tokio::test]
async fn terminal_job_progress_waits_for_queue_space() {
    let (tx, mut rx) = mpsc::channel(1);
    let (progress, callback) = JobProgress::new("fixture-job", &tx, None, true);
    callback(ql_core::StageProgress {
        stage: "installing".to_owned(),
        percent: 70,
        message: "Installing".to_owned(),
        terminal: false,
    });
    callback(ql_core::StageProgress {
        stage: "completed".to_owned(),
        percent: 100,
        message: "Fixture installed".to_owned(),
        terminal: true,
    });
    let completion = tokio::spawn(async move { progress.finish(Ok(())).await });
    tokio::task::yield_now().await;
    assert!(!completion.is_finished());

    let first: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
    let second: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
    assert_eq!(first["params"]["terminal"], false);
    assert_eq!(second["params"]["terminal"], true);
    assert_eq!(second["params"]["job_id"], "fixture-job");
    assert_eq!(second["params"]["message"], "Fixture installed");
    completion.await.unwrap();
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn unix_socket_permissions_hello_stream_cancel_and_idle_exit() {
    let short_id = &Uuid::new_v4().to_string()[..8];
    let dir = PathBuf::from(format!("/tmp/ql-ipc-{short_id}"));
    let sock = dir.join("d.sock");

    let cfg = ServerConfig {
        transport: TransportMode::UnixSocket(sock.clone()),
        idle_timeout: Duration::from_millis(200),
        daemon_version: "0.1.0-test".to_owned(),
    };

    let store = ql_store::StateStore::open_in_memory().unwrap();
    let server =
        tokio::spawn(
            async move { run_server_with_store(cfg, store, CancellationToken::new()).await },
        );

    // Wait briefly for socket bind
    for _ in 0..50 {
        if sock.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(sock.exists());

    let mode = std::fs::metadata(&sock).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);

    let stream = UnixStream::connect(&sock).await.unwrap();
    let (r, mut w) = stream.into_split();
    let mut lines = BufReader::new(r).lines();

    // 1. daemon.hello
    w.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"daemon.hello\",\"params\":{}}\n")
        .await
        .unwrap();
    let resp_line = lines.next_line().await.unwrap().unwrap();
    let resp: Value = serde_json::from_str(&resp_line).unwrap();
    assert_eq!(resp["result"]["protocol"], PROTOCOL_VERSION);
    assert_eq!(resp["result"]["transport"], "unix_socket");

    for (version, id, expected_error) in [
        ("1.0", Value::Null, Some(-32600)),
        ("2.0", Value::Bool(true), Some(-32600)),
        ("2.0", Value::Null, None),
    ] {
        let request = json!({"jsonrpc": version, "id": id, "method": "daemon.hello"});
        w.write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
        let line = tokio::time::timeout(Duration::from_secs(1), lines.next_line())
            .await
            .expect("request with an explicit id should receive a response")
            .unwrap()
            .unwrap();
        let response: Value = serde_json::from_str(&line).unwrap();
        assert!(response.get("id").is_some_and(Value::is_null));
        assert_eq!(response["error"]["code"].as_i64(), expected_error);
    }

    // 2. spike.streamDemo + job.cancel
    w.write_all(
            b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"spike.streamDemo\",\"params\":{\"steps\":20,\"step_delay_ms\":50}}\n",
        )
        .await
        .unwrap();
    let start_line = lines.next_line().await.unwrap().unwrap();
    let start_resp: Value = serde_json::from_str(&start_line).unwrap();
    let job_id = start_resp["result"]["job_id"].as_str().unwrap().to_owned();

    let cancel_req = json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "job.cancel",
        "params": { "job_id": job_id }
    });
    w.write_all(format!("{cancel_req}\n").as_bytes())
        .await
        .unwrap();

    let mut saw_cancelled = false;
    for _ in 0..10 {
        let line = lines.next_line().await.unwrap().unwrap();
        let v: Value = serde_json::from_str(&line).unwrap();
        if v.get("method").and_then(Value::as_str) == Some("job.progress")
            && v["params"]["stage"] == "cancelled"
        {
            saw_cancelled = true;
            break;
        }
    }
    assert!(saw_cancelled);

    // 3. Disconnect and verify server exits cleanly after idle timeout
    drop(w);
    drop(lines);
    let server_res = tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .expect("server should exit on idle timeout")
        .unwrap();
    assert!(server_res.is_ok());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn stopping_a_socket_server_waits_until_jobs_record_their_outcome() {
    fn job(state: &Arc<ServerState>, id: &'static str, finished: &Arc<AtomicUsize>) {
        let cancel = state.register_job(id).unwrap();
        let slot = JobSlotGuard::new(Arc::clone(state), id.to_owned());
        let (state, finished) = (Arc::clone(state), Arc::clone(finished));
        tokio::spawn(async move {
            let _slot = slot;
            cancel.cancelled().await;
            if id == "running" {
                // An open connection starts one more job while the server stops.
                job(&state, "late", &finished);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            finished.fetch_add(1, Ordering::SeqCst);
        });
    }

    let path = PathBuf::from(format!("/tmp/ql-stop-{}.sock", Uuid::new_v4()));
    let listener = UnixListener::bind(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    let store = Arc::new(ql_store::StateStore::open_in_memory().unwrap());
    let state = Arc::new(ServerState::new("fixture", "test".to_owned(), store));
    let finished = Arc::new(AtomicUsize::new(0));
    job(&state, "running", &finished);

    let shutdown = CancellationToken::new();
    shutdown.cancel();
    tokio::time::timeout(
        Duration::from_secs(5),
        serve_unix_listener(
            &listener,
            Arc::clone(&state),
            Duration::from_secs(60),
            shutdown,
        ),
    )
    .await
    .expect("a cancelled job must not hold the server until the deadline")
    .unwrap();
    assert_eq!(finished.load(Ordering::SeqCst), 2);
    assert!(state.background_empty());
}

#[test]
fn rejects_overlong_socket_path() {
    let long_path = PathBuf::from(format!("/tmp/{}/d.sock", "a".repeat(120)));
    let err = bind_unix_socket(&long_path).unwrap_err();
    assert_eq!(err.code, ErrorCode::IpcSocketPathTooLong);
}
#[tokio::test]
async fn binding_preserves_existing_regular_files_and_live_sockets() {
    let short_id = &Uuid::new_v4().to_string()[..8];
    let dir = PathBuf::from(format!("/tmp/ql-bind-{short_id}"));
    let socket = dir.join("d.sock");
    let listener = bind_unix_socket(&socket).unwrap();
    assert_eq!(std::fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
    assert!(bind_unix_socket(&socket).is_err());
    assert!(UnixStream::connect(&socket).await.is_ok());

    let unrelated = dir.join("other");
    std::fs::write(&unrelated, b"fixture").unwrap();
    assert!(bind_unix_socket(&unrelated).is_err());
    assert_eq!(std::fs::read(unrelated).unwrap(), b"fixture");
    drop(listener);
    assert!(bind_unix_socket(&socket).is_ok());
    std::fs::remove_dir_all(dir).unwrap();
}
#[tokio::test]
async fn framer_bounds_input_before_waiting_for_a_newline() {
    let mut buffer = Vec::new();
    let valid = [vec![b'a'; MAX_REQUEST_BYTES], b"\r\n".to_vec()].concat();
    assert_eq!(
        read_request_frame(&mut BufReader::new(valid.as_slice()), &mut buffer)
            .await
            .unwrap(),
        MAX_REQUEST_BYTES + 2
    );
    assert_eq!(buffer.len(), MAX_REQUEST_BYTES);
    let error = read_request_frame(&mut BufReader::new(tokio::io::repeat(b'a')), &mut buffer)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert_eq!(buffer.len(), MAX_REQUEST_BYTES + 2);
}

#[tokio::test]
async fn launchd_listener_adoption_requires_a_named_unix_stream_socket() {
    let (stream, _peer) = StdUnixStream::pair().unwrap();
    assert!(adopt_launchd_listener(stream.into()).is_err());
    let tcp = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    assert!(adopt_launchd_listener(tcp.into()).is_err());

    let path = PathBuf::from(format!("/tmp/ql-listener-{}.sock", Uuid::new_v4()));
    let listener = StdUnixListener::bind(&path).unwrap();
    let result = adopt_launchd_listener(listener.into());
    std::fs::remove_file(&path).unwrap();
    assert!(result.is_ok(), "{result:?}");
}

#[test]
fn launchd_socket_alias_points_to_the_active_socket_and_is_removed() {
    use std::os::unix::fs::PermissionsExt;

    let base = PathBuf::from("/tmp").join(format!("ql-alias-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&base).unwrap();
    let actual = base.join("launchd.sock");
    let listener = StdUnixListener::bind(&actual).unwrap();
    let run_dir = base.join("run");
    let alias = publish_socket_alias_in(&actual, &run_dir).unwrap();
    assert_eq!(std::fs::read_link(&alias).unwrap(), actual);
    assert_eq!(
        std::fs::metadata(&run_dir).unwrap().permissions().mode() & 0o777,
        0o700
    );

    std::fs::remove_file(&alias).unwrap();
    std::fs::write(&alias, b"not a socket").unwrap();
    assert!(publish_socket_alias_in(&actual, &run_dir).is_none());
    std::fs::remove_file(&alias).unwrap();

    let alias = publish_socket_alias_in(&actual, &run_dir).unwrap();
    remove_socket_alias(&alias, &base.join("other.sock"));
    assert!(alias.symlink_metadata().is_ok());
    remove_socket_alias(&alias, &actual);
    assert!(!alias.exists());
    assert!(actual.exists());
    drop(listener);
    std::fs::remove_file(&actual).unwrap();
    std::fs::remove_dir_all(&base).unwrap();
}

#[tokio::test]
async fn revoke_certificate_requires_explicit_confirmation() {
    let store = Arc::new(ql_store::StateStore::open_in_memory().unwrap());
    let state = Arc::new(ServerState::new("fixture", "test".to_owned(), store));
    let (tx, _rx) = mpsc::channel(1);
    let resp = dispatch_request(
        RpcRequest {
            jsonrpc: "2.0".to_owned(),
            id: Some(json!(1)),
            method: "accounts.revokeCertificate".to_owned(),
            params: json!({"apple_id": "a@example.com", "serial_number": "123"}),
        },
        state,
        tx,
    )
    .await
    .unwrap();
    let err = resp.error.unwrap();
    assert_eq!(err.code, -32602);
    assert_eq!(err.data.unwrap().code, ErrorCode::IpcProtocolError);
}

#[tokio::test]
async fn syslog_streams_are_bounded_independently_of_jobs() {
    let store = Arc::new(ql_store::StateStore::open_in_memory().unwrap());
    let state = ServerState::new("fixture", "test".to_owned(), store);
    for id in 0..MAX_SYSLOG_STREAMS {
        state.register_syslog(&format!("s-{id}")).unwrap();
    }
    assert!(state.register_syslog("overflow").is_err());
    // Job slots remain completely independent.
    for id in 0..MAX_ACTIVE_JOBS {
        state.register_job(&format!("j-{id}")).unwrap();
    }
}

#[tokio::test]
async fn concurrent_rpcs_on_one_connection_and_device_hub_fanout() {
    let store = Arc::new(ql_store::StateStore::open_in_memory().unwrap());
    let state = Arc::new(ServerState::new("fixture", "test".to_owned(), store));

    // Verify DeviceHub shares subscriber count and cancels watcher when last drops.
    let (c1, _rx1) = mpsc::channel(4);
    let (c2, _rx2) = mpsc::channel(4);
    let w1 = state.device_hub.subscribe(c1);
    let w2 = state.device_hub.subscribe(c2);
    assert_eq!(state.device_hub.state.lock().unwrap().subscribers, 2);
    drop(w1);
    assert!(
        state
            .device_hub
            .state
            .lock()
            .unwrap()
            .watcher_cancel
            .is_some()
    );
    drop(w2);
    assert_eq!(state.device_hub.state.lock().unwrap().subscribers, 0);
    assert!(
        state
            .device_hub
            .state
            .lock()
            .unwrap()
            .watcher_cancel
            .is_none()
    );

    // Verify pipelined RPCs on a single connection all respond cleanly.
    let (client, server) = tokio::io::duplex(8192);
    let (reader, writer) = tokio::io::split(server);
    let conn = tokio::spawn(handle_connection(reader, writer, Arc::clone(&state)));
    let (cr, mut cw) = tokio::io::split(client);
    let mut lines = BufReader::new(cr).lines();
    cw.write_all(
        b"{\"jsonrpc\":\"2.0\",\"id\":10,\"method\":\"daemon.hello\",\"params\":{}}\n\
              {\"jsonrpc\":\"2.0\",\"id\":11,\"method\":\"settings.get\",\"params\":{}}\n\
              {\"jsonrpc\":\"2.0\",\"id\":12,\"method\":\"profile.status\",\"params\":{}}\n",
    )
    .await
    .unwrap();
    cw.shutdown().await.unwrap();
    drop(cw);

    let mut seen = std::collections::HashSet::new();
    for _ in 0..3 {
        let line = tokio::time::timeout(Duration::from_secs(2), lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let v: Value = serde_json::from_str(&line).unwrap();
        seen.insert(v["id"].as_i64().unwrap());
    }
    assert_eq!(seen, std::collections::HashSet::from([10, 11, 12]));
    tokio::time::timeout(Duration::from_secs(2), conn)
        .await
        .unwrap()
        .unwrap();
}

#[test]
fn inventory_uses_one_identity_and_preserves_public_fields_when_retry_is_invalid() {
    let store = ql_store::StateStore::open_in_memory().unwrap();
    let app = ql_store::ManagedAppRecord {
        id: "inventory".into(),
        device_udid: "fixture".into(),
        apple_id: "test@example.org".into(),
        team_id: "TEAM".into(),
        original_bundle_id: "com.original".into(),
        signed_bundle_id: "com.original.team".into(),
        app_name: "Demo".into(),
        ipa_storage_path: "/missing/private.ipa".into(),
        recipe_json: "{}".into(),
        signing_mode: "apple_id_sideload".into(),
        cert_expires_at: None,
        profile_expires_at: "2030-01-01T00:00:00Z".parse().unwrap(),
        auto_refresh: true,
        last_refreshed_at: None,
        last_error: None,
        status: "active".into(),
    };
    store.upsert_managed_app(&app).unwrap();
    store
        .set_setting("refresh_retry:inventory", &"invalid")
        .unwrap();
    let view = serde_json::from_str::<Value>(&refresh::inventory(&store, json!(1)).unwrap())
        .unwrap()["result"]
        .clone();
    assert_eq!(view["installations"].as_array().unwrap().len(), 1);
    let row = &view["apps"][0];
    for (key, value) in json!(app).as_object().unwrap() {
        if matches!(key.as_str(), "recipe_json" | "ipa_storage_path") {
            assert!(row.get(key).is_none());
        } else {
            assert_eq!(row.get(key), Some(value));
        }
    }
    assert!(row["next_refresh"].is_null());
    store.begin_install(&ql_core::from_managed(&app)).unwrap();
    let pending = serde_json::from_str::<Value>(&refresh::inventory(&store, json!(1)).unwrap())
        .unwrap()["result"]
        .clone();
    assert_eq!(pending["installations"].as_array().unwrap().len(), 1);
    assert_eq!(pending["apps"][0]["status"], "pending");
    assert!(pending["apps"][0]["next_refresh"].is_null());
}

async fn ask(store: ql_store::StateStore, method: &str, params: Value) -> RpcResponse {
    let state = Arc::new(ServerState::new(
        "fixture",
        "test".to_owned(),
        Arc::new(store),
    ));
    let request = serde_json::from_value(
        json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }),
    )
    .unwrap();
    dispatch_request(request, state, mpsc::channel(1).0)
        .await
        .unwrap_or_else(|| panic!("{method} sent no answer"))
}

fn empty_store() -> ql_store::StateStore {
    ql_store::StateStore::open_in_memory().unwrap()
}

/// The GUI shows these messages and decides by these codes.
#[tokio::test]
async fn every_method_refuses_bad_parameters_with_its_own_message() {
    let login = json!({ "apple_id": "nobody@example.com" });
    let bad_code = json!({ "session_id": "x", "code": "12a456" });
    let bad_data = json!({ "udid": "x", "bundle_id": "b", "remote_path": "r", "data_base64": "*" });
    let none = json!({});
    for (method, params, message) in [
        ("devices.apps.list", &none, "missing required param: udid"),
        (
            "devices.pairing.export",
            &none,
            "missing required param: udid",
        ),
        (
            "devices.pairing.export",
            &json!({ "udid": "x", "confirmed": false }),
            "Pairing export requires explicit confirmation",
        ),
        (
            "devices.pairing.inject",
            &json!({ "udid": "x" }),
            "missing required params: udid, bundle_id, remote_path, data_base64",
        ),
        (
            "devices.pairing.inject",
            &bad_data,
            "invalid base64: Invalid symbol 42, offset 0.",
        ),
        ("device.syslog.start", &none, "missing required param: udid"),
        (
            "device.syslog.stop",
            &none,
            "missing required param: stream_id",
        ),
        (
            "accounts.add",
            &none,
            "invalid account record: missing field `apple_id`",
        ),
        ("accounts.remove", &none, "missing required param: apple_id"),
        (
            "accounts.signOut",
            &none,
            "missing required param: apple_id",
        ),
        ("accounts.teams", &none, "missing Apple ID"),
        ("accounts.listCertificates", &none, "missing Apple ID"),
        (
            "accounts.revokeCertificate",
            &json!({ "confirmed": true }),
            "missing required params: apple_id, serial_number",
        ),
        (
            "accounts.login",
            &login,
            "missing required params: apple_id, password",
        ),
        (
            "accounts.cancel2fa",
            &none,
            "missing required param: session_id",
        ),
        (
            "accounts.requestSms2fa",
            &none,
            "missing required param: session_id",
        ),
        (
            "accounts.submit2fa",
            &json!({ "session_id": "x" }),
            "missing required params: session_id, code",
        ),
        (
            "accounts.submit2fa",
            &bad_code,
            "Enter a 6-digit verification code",
        ),
        (
            "apps.setAutoRefresh",
            &json!({ "id": "x" }),
            "missing required params: id, enabled",
        ),
        ("apps.remove", &none, "missing required param: id"),
        ("refresh.now", &json!({ "app_id": 5 }), "invalid app_id"),
        ("ipa.inspect", &none, "missing required param: path"),
        (
            "job.start",
            &none,
            "invalid job.start params: missing field `ipa_path`",
        ),
        (
            "job.start",
            &json!({ "client_job_id": "x" }),
            "client_job_id must be a UUID",
        ),
        ("job.status", &none, "missing job_id"),
        ("job.cancel", &none, "missing required param: job_id"),
        (
            "settings.set",
            &json!({ "upload_chunk_mb": "many" }),
            "invalid settings: invalid type: string \"many\", expected usize",
        ),
    ] {
        let response = ask(empty_store(), method, params.clone()).await;
        let error = response
            .error
            .unwrap_or_else(|| panic!("{method} accepted {params}"));
        assert_eq!(
            (error.code, error.message.as_str()),
            (-32602, message),
            "{method}"
        );
        let expected = if *params == bad_code {
            ErrorCode::AppleTwoFactorFailed
        } else {
            ErrorCode::IpcProtocolError
        };
        assert_eq!(error.data.unwrap().code, expected, "{method}");
    }
}

#[tokio::test]
async fn every_method_reports_which_part_failed() {
    let support = tempfile::tempdir().unwrap();
    ql_store::use_test_support_dir(support.path());
    let account = json!({ "apple_id": "nobody@example.com" });
    let revoke =
        json!({ "confirmed": true, "apple_id": "nobody@example.com", "serial_number": "1" });
    let code = json!({ "session_id": "x", "code": "123456" });
    for (method, params, rpc_code, error_code) in [
        (
            "ipa.inspect",
            json!({ "path": "/nonexistent" }),
            -32020,
            ErrorCode::IpaCorruptArchive,
        ),
        (
            "apps.setAutoRefresh",
            json!({ "id": "x", "enabled": true }),
            -32030,
            ErrorCode::ManagedAppChanged,
        ),
        (
            "accounts.teams",
            account.clone(),
            -32040,
            ErrorCode::AppleSessionExpired,
        ),
        (
            "accounts.listCertificates",
            account.clone(),
            -32040,
            ErrorCode::AppleSessionExpired,
        ),
        (
            "accounts.revokeCertificate",
            revoke.clone(),
            -32040,
            ErrorCode::AppleSessionExpired,
        ),
        (
            "accounts.requestSms2fa",
            code.clone(),
            -32040,
            ErrorCode::AppleSessionExpired,
        ),
        (
            "accounts.submit2fa",
            code.clone(),
            -32040,
            ErrorCode::AppleSessionExpired,
        ),
        (
            "job.status",
            json!({ "job_id": "x" }),
            -32060,
            ErrorCode::JobNotFound,
        ),
        (
            "job.cancel",
            json!({ "job_id": "x" }),
            -32004,
            ErrorCode::JobNotFound,
        ),
        (
            "no.such.method",
            json!({}),
            -32601,
            ErrorCode::IpcProtocolError,
        ),
    ] {
        let error = ask(empty_store(), method, params).await.error.unwrap();
        assert_eq!(
            (error.code, error.data.unwrap().code),
            (rpc_code, error_code),
            "{method}"
        );
    }

    // Damaged settings stop every method that depends on them.
    for (method, params) in [
        ("settings.get", json!({})),
        ("anisette.status", json!({})),
        ("anisette.checkServer", json!({})),
        ("accounts.teams", account.clone()),
        ("accounts.listCertificates", account.clone()),
        ("accounts.revokeCertificate", revoke),
        (
            "accounts.login",
            json!({ "apple_id": "nobody@example.com", "password": "invented" }),
        ),
        ("accounts.requestSms2fa", code.clone()),
        ("accounts.submit2fa", code),
        ("apps.list", json!({})),
    ] {
        let store = empty_store();
        store.set_setting("app_settings", &json!("broken")).unwrap();
        let error = ask(store, method, params).await.error.unwrap();
        assert_eq!(
            (error.code, error.data.unwrap().code),
            (-32030, ErrorCode::ConfigInvalid),
            "{method}"
        );
    }

    for (method, params) in [
        ("accounts.remove", account.clone()),
        ("accounts.signOut", account),
        ("accounts.cancel2fa", json!({ "session_id": "x" })),
        ("apps.remove", json!({ "id": "x" })),
        ("device.syslog.stop", json!({ "stream_id": "x" })),
    ] {
        let response = ask(empty_store(), method, params).await;
        assert_eq!(response.result, Some(json!({ "ok": true })), "{method}");
    }
}
