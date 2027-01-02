//! Whole Apple ID installations against the fake Apple and the fake iPhone in `fake_apple`.
use super::fake_apple::*;
use super::*;

const SIGNED_ID: &str = "com.example.demo.TEAMFAKE01";

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|name| (*name).to_owned()).collect()
}

fn stages(list: &[(&str, u8)]) -> Vec<(String, u8)> {
    list.iter().map(|(s, p)| ((*s).to_owned(), *p)).collect()
}

/// The installed app is complete, and its identifiers, profiles and seals fit together.
/// `codesign --verify` cannot judge it: it stops at the unknown certificate.
fn assert_signed(app: &Path, main_id: &str) {
    assert_eq!(std::fs::read(app.join("Assets.car")).unwrap(), assets());
    let report = analyze_app_bundle(app, false).unwrap();
    assert_eq!(report.bundle_id, main_id);
    for (bundle, name, id) in [
        (app.to_owned(), "Demo", main_id.to_owned()),
        (
            app.join("PlugIns/Widget.appex"),
            "Widget",
            format!("{main_id}.widget"),
        ),
    ] {
        let grants = verified_entitlements(&bundle, name);
        assert_eq!(
            grants["application-identifier"].as_string(),
            Some(format!("{TEAM}.{id}").as_str())
        );
        let profile = std::fs::read(bundle.join("embedded.mobileprovision")).unwrap();
        let profile = ql_sign::provision::parse_verified_mobileprovision(&profile).unwrap();
        assert_eq!(profile.provisioned_devices, [PHONE]);
    }
}

#[tokio::test]
async fn a_first_installation_signs_while_the_upload_runs() {
    let world = World::new().await;
    let receiving = Arc::clone(&world.phone.receiving);
    // Apple answers only after the iPhone has part of the file: both must run at once.
    world.script(move |endpoint| match endpoint {
        "submitDevelopmentCSR" => Answer::After(Arc::clone(&receiving)),
        _ => Answer::Normal,
    });
    let outcome = world.run(world.request(world.ipa("1.0"))).await.unwrap();
    assert_eq!(outcome, SideloadOutcome::Installed);
    assert_eq!(
        world.requests(),
        [
            "listTeams",
            "listAllDevelopmentCerts",
            "submitDevelopmentCSR",
            "listAllDevelopmentCerts",
            "listDevices",
            "addDevice",
            "listAppIds",
            "addAppId",
            "downloadTeamProvisioningProfile",
            "listAppIds",
            "addAppId",
            "downloadTeamProvisioningProfile",
        ]
    );
    assert_eq!(
        *world.phone.attempts.lock().unwrap(),
        [Route::Streamed],
        "one upload and one installation"
    );
    assert_signed(&world.installed_app(), SIGNED_ID);

    let seen = world.stages();
    let before_upload = [
        ("unpacking", 10),
        ("patching", 25),
        ("authenticating", 40),
        ("authenticating", 45),
        ("provisioning", 50),
        ("signing", 55),
    ];
    assert_eq!(seen[..6], stages(&before_upload));
    assert!(seen[6..].iter().any(|(stage, _)| stage == "uploading"));
    assert!(!seen.iter().any(|(stage, _)| stage == "packing"));
    assert!(seen.is_sorted_by_key(|(_, percent)| *percent), "{seen:?}");
    assert_eq!(
        seen[seen.len() - 3..],
        stages(&[("uploading", 88), ("installing", 94), ("completed", 100)])
    );
    assert!(world.last_message().terminal);

    let app = world.store.managed_app(&format!("{PHONE}:{SIGNED_ID}"));
    let app = app.unwrap().expect("the app is saved for Auto-Refresh");
    assert_eq!(app.original_bundle_id, SOURCE_ID);
    assert_eq!(app.signed_bundle_id, SIGNED_ID);
    assert_eq!(
        (app.team_id.as_str(), app.apple_id.as_str()),
        (TEAM, world.apple_id.as_str())
    );
    assert_eq!((app.status.as_str(), app.auto_refresh), ("active", true));
    assert_eq!(app.cert_expires_at.unwrap().to_rfc3339()[..4], *"2040");
    let days = (app.profile_expires_at - Utc::now()).num_hours();
    assert!((160..=168).contains(&days), "{days} hours");
    assert!(Path::new(&app.ipa_storage_path).starts_with(world.support.path()));
    assert!(Path::new(&app.ipa_storage_path).is_file());
    assert!(!world.store.install_pending(&app).unwrap());
    assert_eq!(world.history(), ["installed"]);

    let accounts = world.store.list_accounts().unwrap();
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].team_name.as_deref(), Some("Test Team"));
    assert_eq!(accounts[0].cached_app_ids_remaining, Some(8));
}

#[tokio::test]
async fn updates_and_refreshes_ask_apple_for_nothing_new() {
    const READ_ONLY: [&str; 7] = [
        "listTeams",
        "listAllDevelopmentCerts",
        "listDevices",
        "listAppIds",
        "downloadTeamProvisioningProfile",
        "listAppIds",
        "downloadTeamProvisioningProfile",
    ];
    let world = World::new().await;
    world.run(world.request(world.ipa("1.0"))).await.unwrap();
    let first = world.store.list_managed_apps().unwrap().remove(0);

    world.run(world.request(world.ipa("2.0"))).await.unwrap();
    assert_eq!(world.requests(), READ_ONLY);
    let app = world.installed_app();
    assert_signed(&app, SIGNED_ID);
    assert_eq!(analyze_app_bundle(&app, false).unwrap().version, "2.0");
    let second = world.store.list_managed_apps().unwrap();
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].id, first.id);
    assert!(
        !Path::new(&first.ipa_storage_path).exists(),
        "the replaced copy is removed"
    );

    assert_eq!(world.refresh_all().await, 1);
    assert_eq!(world.requests(), READ_ONLY);
    assert_signed(&world.installed_app(), SIGNED_ID);
    let refreshed = world.store.list_managed_apps().unwrap();
    assert_eq!(refreshed.len(), 1);
    assert!(refreshed[0].last_refreshed_at > second[0].last_refreshed_at);
    assert_eq!(refreshed[0].ipa_storage_path, second[0].ipa_storage_path);
    assert!(Path::new(&refreshed[0].ipa_storage_path).is_file());
    assert_eq!(world.phone.installed.lock().unwrap().len(), 3);
    assert_eq!(world.history(), ["refreshed", "installed", "installed"]);
}

#[tokio::test]
async fn an_interrupted_stream_is_sent_again_without_asking_apple_again() {
    for fault in [
        Fault::Upload(ErrorCode::DeviceTransportError),
        Fault::Upload(ErrorCode::DeviceWifiAsleep),
        Fault::Finish(ErrorCode::DeviceTransportError),
    ] {
        let world = World::new().await;
        *world.phone.fault.lock().unwrap() = Some(fault);
        let outcome = world.run(world.request(world.ipa("1.0"))).await.unwrap();
        assert_eq!(outcome, SideloadOutcome::Installed);
        assert_eq!(
            *world.phone.attempts.lock().unwrap(),
            [Route::Streamed, Route::Packed]
        );
        let requests = world.requests();
        assert_eq!(requests.iter().filter(|r| *r == "listTeams").count(), 1);
        assert_eq!(requests.iter().filter(|r| *r == "addAppId").count(), 2);
        assert!(world.stages().contains(&("packing".to_owned(), 70)));
        assert_signed(&world.installed_app(), SIGNED_ID);
        assert_eq!(world.store.list_managed_apps().unwrap().len(), 1);
        assert_eq!(world.history(), ["installed"]);
    }
}

#[tokio::test]
async fn a_device_error_that_a_new_upload_cannot_fix_ends_the_job() {
    for (fault, code, history) in [
        (
            Fault::Upload(ErrorCode::DeviceLocked),
            ErrorCode::DeviceLocked,
            &[][..],
        ),
        (
            Fault::Finish(ErrorCode::DeviceLocked),
            ErrorCode::DeviceLocked,
            &["failed"],
        ),
        (
            Fault::Finish(ErrorCode::JobCancelled),
            ErrorCode::JobCancelled,
            &["failed"],
        ),
    ] {
        let world = World::new().await;
        *world.phone.fault.lock().unwrap() = Some(fault);
        let error = world
            .run(world.request(world.ipa("1.0")))
            .await
            .unwrap_err();
        assert_eq!(error.code, code);
        assert_eq!(*world.phone.attempts.lock().unwrap(), [Route::Streamed]);
        assert!(world.phone.installed.lock().unwrap().is_empty());
        assert!(world.store.list_managed_apps().unwrap().is_empty());
        assert!(world.store.installations().unwrap().is_empty());
        assert_eq!(world.history(), history);
    }
}

#[tokio::test]
async fn a_connection_lost_during_installation_never_starts_a_second_one() {
    for streaming in [true, false] {
        let mut world = World::new().await;
        world.phone.streaming = streaming;
        let fault = Fault::Install(ErrorCode::DeviceTransportError);
        *world.phone.fault.lock().unwrap() = Some(fault);
        let error = world
            .run(world.request(world.ipa("1.0")))
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::DeviceTransportError);
        assert_eq!(world.phone.attempts.lock().unwrap().len(), 1);
        // The app may be on the iPhone, so its identity stays reserved.
        let installations = world.store.installations().unwrap();
        assert_eq!(installations.len(), 1);
        assert!(installations[0].pending);
        assert_eq!(installations[0].signed_bundle_id, SIGNED_ID);
        assert_eq!(world.history(), ["unknown"]);
        assert!(!world.last_message().terminal);
    }
}

#[tokio::test]
async fn without_streaming_the_signed_app_is_packed_first() {
    for device_streams in [true, false] {
        let mut world = World::new().await;
        world.phone.streaming = device_streams;
        let mut req = world.request(world.ipa("1.0"));
        req.dynamic_upload = !device_streams;
        world.run(req).await.unwrap();
        assert_eq!(*world.phone.attempts.lock().unwrap(), [Route::Packed]);
        assert_eq!(
            world.stages(),
            stages(&[
                ("unpacking", 10),
                ("patching", 25),
                ("authenticating", 40),
                ("authenticating", 45),
                ("provisioning", 50),
                ("signing", 55),
                ("packing", 70),
                ("uploading", 88),
                ("installing", 94),
                ("completed", 100),
            ])
        );
        assert_signed(&world.installed_app(), SIGNED_ID);
        assert!(!world.phone.packed_files.lock().unwrap()[0].exists());
    }
}

#[tokio::test]
async fn cancelling_while_apple_answers_installs_nothing() {
    for streaming in [true, false] {
        // Each request is followed by a different check for the cancellation.
        for (endpoint, last) in [
            ("listAllDevelopmentCerts", "listAllDevelopmentCerts"),
            (
                "downloadTeamProvisioningProfile",
                "downloadTeamProvisioningProfile",
            ),
        ] {
            let mut world = World::new().await;
            world.phone.streaming = streaming;
            let cancel = world.cancel.clone();
            world.script(move |asked| {
                if asked == endpoint {
                    cancel.cancel();
                }
                Answer::Normal
            });
            let error = world
                .run(world.request(world.ipa("1.0")))
                .await
                .unwrap_err();
            assert_eq!(error.code, ErrorCode::JobCancelled);
            assert_eq!(error.message, "job cancelled");
            let requests = world.requests();
            assert_eq!(requests.last().unwrap(), last);
            // The extension is never prepared after the cancellation.
            assert!(requests.iter().filter(|r| *r == "addAppId").count() <= 1);
            assert!(world.phone.installed.lock().unwrap().is_empty());
            assert!(world.store.installations().unwrap().is_empty());
            assert!(world.store.list_managed_apps().unwrap().is_empty());
            assert!(world.history().is_empty());
        }
    }
}

#[tokio::test]
async fn a_refusal_by_apple_reaches_the_user_and_stops_the_upload() {
    for streaming in [true, false] {
        let mut world = World::new().await;
        world.phone.streaming = streaming;
        world.script(|endpoint| match endpoint {
            "addAppId" => Answer::Refuse(9400, "Your maximum App ID limit has been reached."),
            _ => Answer::Normal,
        });
        let error = world
            .run(world.request(world.ipa("1.0")))
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::AppleAppIdLimitReached);
        assert_eq!(world.requests().last().unwrap(), "addAppId");
        assert!(world.phone.installed.lock().unwrap().is_empty());
        assert!(world.store.installations().unwrap().is_empty());
    }
}

#[tokio::test]
async fn a_refresh_stops_when_the_app_changed_meanwhile() {
    for streaming in [true, false] {
        let mut world = World::new().await;
        world.run(world.request(world.ipa("1.0"))).await.unwrap();
        let app = world.store.list_managed_apps().unwrap().remove(0);
        world.phone.streaming = streaming;
        // The user turns Auto-Refresh off while the app is being signed.
        let (store, id) = (Arc::clone(&world.store), app.id.clone());
        world.script(move |endpoint| {
            if endpoint == "downloadTeamProvisioningProfile" {
                store.set_managed_app_auto_refresh(&id, false).unwrap();
            }
            Answer::Normal
        });
        assert_eq!(world.refresh_all().await, 0);
        assert_eq!(
            world.requests().last().unwrap(),
            "downloadTeamProvisioningProfile"
        );
        assert_eq!(world.phone.installed.lock().unwrap().len(), 1);
        assert_eq!(world.history(), ["installed"]);
        let kept = world.store.list_managed_apps().unwrap().remove(0);
        assert!(!kept.auto_refresh);
        assert_eq!(kept.last_refreshed_at, app.last_refreshed_at);
    }
}

#[tokio::test]
async fn requested_app_groups_must_be_granted() {
    let world = World::new().await;
    let mut req = world.request(world.ipa("1.0"));
    req.recipe.app_groups = names(&["group.com.example.demo"]);
    world.apple.records.lock().unwrap().withhold_groups = Some("");
    let error = world.run(req.clone()).await.unwrap_err();
    assert!(error.message.contains("App Groups"), "{error:?}");
    assert!(world.phone.installed.lock().unwrap().is_empty());

    world.apple.records.lock().unwrap().withhold_groups = None;
    world.run(req).await.unwrap();
    let requests = world.requests();
    assert!(!requests.contains(&"addApplicationGroup".to_owned()));
    let app = world.installed_app();
    let granted = verified_entitlements(&app, "Demo");
    assert_eq!(
        granted["com.apple.security.application-groups"]
            .as_array()
            .unwrap()[0]
            .as_string(),
        Some("group.com.example.demo")
    );
    // The extension never used App Groups, so it gets none.
    let widget = verified_entitlements(&app.join("PlugIns/Widget.appex"), "Widget");
    assert!(!widget.contains_key("com.apple.security.application-groups"));
}

#[tokio::test]
async fn an_extension_that_used_app_groups_must_get_them_too() {
    let world = World::new().await;
    let source = world.unpack(&world.ipa("1.0"));
    let entitlements = world.path("widget.plist");
    std::fs::write(
        &entitlements,
        r#"<?xml version="1.0"?><plist version="1.0"><dict>
        <key>com.apple.security.application-groups</key>
        <array><string>group.com.example.original</string></array></dict></plist>"#,
    )
    .unwrap();
    let signed = std::process::Command::new("/usr/bin/codesign")
        .args(["--force", "--sign", "-", "--entitlements"])
        .args([&entitlements, &source.join("PlugIns/Widget.appex")])
        .output()
        .unwrap();
    assert!(signed.status.success(), "{signed:?}");
    let ipa = world.path("grouped.ipa");
    let root = source.parent().unwrap().parent().unwrap();
    ql_ipa::archive::pack_ipa(root, &ipa).unwrap();

    let mut req = world.request(ipa);
    req.recipe.app_groups = names(&["group.com.example.demo"]);
    world.apple.records.lock().unwrap().withhold_groups = Some(".widget");
    let error = world.run(req.clone()).await.unwrap_err();
    assert!(error.message.contains("App Groups"), "{error:?}");
    assert!(world.phone.installed.lock().unwrap().is_empty());

    world.apple.records.lock().unwrap().withhold_groups = None;
    world.run(req).await.unwrap();
    let widget = world.installed_app().join("PlugIns/Widget.appex");
    let granted = verified_entitlements(&widget, "Widget");
    assert_eq!(
        granted["com.apple.security.application-groups"],
        plist::Value::Array(vec!["group.com.example.demo".into()])
    );
}

#[tokio::test]
async fn an_exported_app_is_signed_without_registering_a_device() {
    let world = World::new().await;
    world.apple.records.lock().unwrap().devices = names(&[PHONE]);
    let out = world.path("exported.ipa");
    let mut req = world.request(world.ipa("1.0"));
    req.signing_mode = SigningMode::ExportIpa;
    req.export_signed = true;
    req.export_path = Some(out.clone());
    req.target_udid = None;
    let outcome = world.run(req).await.unwrap();
    assert_eq!(outcome, SideloadOutcome::Exported(out.clone()));
    assert!(!world.requests().iter().any(|r| r.ends_with("Devices")));
    assert_signed(&world.unpack(&out), SIGNED_ID);
    assert!(world.phone.attempts.lock().unwrap().is_empty());
    assert!(world.store.list_managed_apps().unwrap().is_empty());
    let seen = world.stages();
    assert_eq!(
        seen[seen.len() - 2..],
        stages(&[("exporting", 85), ("completed", 100)])
    );
    let last = world.last_message();
    assert!(last.terminal);
    assert!(last.message.starts_with("Exported Apple ID-signed IPA to "));
}

#[tokio::test]
async fn an_imported_key_signs_now_and_at_every_refresh() {
    let world = World::new().await;
    let key = new_key();
    let pair = rcgen::KeyPair::from_pem(&key).unwrap();
    let certificate = issue_certificate(&pair);
    let path = |name: &str| world.path(name).display().to_string();
    let (key_file, der, pem, p12) = (path("key"), path("der"), path("pem"), path("key.p12"));
    std::fs::write(&key_file, &key).unwrap();
    std::fs::write(&der, &certificate).unwrap();
    let convert = ["x509", "-inform", "DER", "-in", &der, "-out", &pem];
    run("/usr/bin/openssl", &convert);
    run(
        "/usr/bin/openssl",
        &[
            "pkcs12",
            "-export",
            "-inkey",
            &key_file,
            "-in",
            &pem,
            "-passout",
            "pass:fixture",
            "-out",
            &p12,
        ],
    );
    let mut req = world.request(world.ipa("1.0"));
    req.reuse_development_p12 = true;
    req.p12_path = Some(p12.into());
    req.p12_password = Some(SecretString::new("fixture".to_owned()));

    // Apple does not know the certificate: nothing may be issued for an imported key.
    let error = world.run(req.clone()).await.unwrap_err();
    assert_eq!(
        error.code,
        ErrorCode::AppleDevelopmentCertificateUnavailable
    );
    assert_eq!(world.requests(), ["listTeams", "listAllDevelopmentCerts"]);

    let used = |app: &Path| {
        let program = std::fs::read(app.join("Demo")).unwrap();
        let public = pair.public_key_raw();
        program.windows(public.len()).any(|w| w == public)
    };
    let known = &world.apple.records;
    known.lock().unwrap().certificates.push(certificate.clone());
    world.run(req).await.unwrap();
    assert!(
        !world
            .requests()
            .contains(&"submitDevelopmentCSR".to_owned())
    );
    assert!(used(&world.installed_app()));
    assert_eq!(world.refresh_all().await, 1);
    assert!(
        !world
            .requests()
            .contains(&"submitDevelopmentCSR".to_owned())
    );
    assert!(used(&world.installed_app()));
}

#[tokio::test]
async fn a_new_team_gets_one_key_that_is_kept() {
    let world = World::new().await;
    let account = format!("devkey:{}:{TEAM}", world.apple_id);
    let matches = |name: &str| name == account;
    world
        .vault()
        .delete_matching(KEYCHAIN_SERVICE, matches)
        .unwrap();
    world.run(world.request(world.ipa("1.0"))).await.unwrap();
    let key = || world.vault().get_secret(KEYCHAIN_SERVICE, &account);
    let first = key().unwrap().expect("the new key is saved");
    world.run(world.request(world.ipa("2.0"))).await.unwrap();
    assert_eq!(key().unwrap().unwrap().expose(), first.expose());
    assert_eq!(world.apple.records.lock().unwrap().certificates.len(), 1);
}

#[tokio::test]
async fn an_expired_session_pauses_refreshes_until_the_next_sign_in() {
    let world = World::new().await;
    world.run(world.request(world.ipa("1.0"))).await.unwrap();
    let refreshed = world.refresh_summary().await.apps.remove(0);
    assert_eq!(refreshed.error_code, None);
    world.script(|_| Answer::Refuse(1100, "Your session has expired."));
    let paused = world.refresh_summary().await;
    assert_eq!((paused.refreshed, paused.failed), (0, 1));
    assert_eq!(paused.apps[0].id, refreshed.id);
    assert_eq!(
        paused.apps[0].error_code,
        Some(ErrorCode::AppleSessionExpired)
    );
    assert_eq!(world.requests(), ["listTeams"]);
    let app = world.store.list_managed_apps().unwrap().remove(0);
    assert_eq!(app.status, "needs_reauth");
    // A paused app is not tried again.
    assert_eq!(world.refresh_all().await, 0);
    assert!(world.requests().is_empty());
    assert_eq!(world.phone.installed.lock().unwrap().len(), 2);
}
