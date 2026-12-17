//! Bind updates to their original team and signed identifiers before provisioning.
use super::*;
use ql_store::Installation;

fn conflict(message: &str) -> QlError {
    QlError::new(ErrorCode::AppleSigningIdentityChanged, message, false)
}

pub(super) fn previous_install(
    store: &StateStore,
    device: &str,
    source: &str,
) -> Result<Option<Installation>, QlError> {
    let known = store.matching_installations(device, source)?;
    if let Some(found) = known.into_iter().find(|i| {
        i.device_udid.eq_ignore_ascii_case(device)
            && i.team_id.is_some()
            && (i.original_bundle_id.eq_ignore_ascii_case(source)
                || i.signed_bundle_id.eq_ignore_ascii_case(source))
    }) {
        return Ok(Some(found));
    }
    // Upgrade existing 1.0 installations in place, even with a paused schedule.
    let old = store.list_managed_apps()?.into_iter().find(|app| {
        app.device_udid.eq_ignore_ascii_case(device)
            && (app.original_bundle_id.eq_ignore_ascii_case(source)
                || app.signed_bundle_id.eq_ignore_ascii_case(source))
    });
    Ok(old.as_ref().map(from_managed))
}

/// An already-signed IPA cannot be renamed. Direct P12 signing may
/// restore a stored identifier, subject to the supplied profiles.
pub(super) fn direct_update(
    store: &StateStore,
    device: &str,
    source: &str,
) -> Result<Option<Installation>, QlError> {
    if let Some(known) = previous_install(store, device, source)? {
        return Ok(Some(known));
    }
    Ok(store
        .matching_installations(device, source)?
        .into_iter()
        .find(|item| {
            item.device_udid.eq_ignore_ascii_case(device)
                && (item.original_bundle_id.eq_ignore_ascii_case(source)
                    || item.signed_bundle_id.eq_ignore_ascii_case(source))
        }))
}

pub(super) fn resolve_update(
    store: &StateStore,
    device: &str,
    source: &str,
    team: &str,
    custom: Option<&str>,
) -> Result<Option<Installation>, QlError> {
    if source == "unknown.bundle" || source.is_empty() {
        return Err(conflict(
            "A valid original Bundle ID is required for Apple ID signing.",
        ));
    }
    if let Some(old) = previous_install(store, device, source)? {
        if old.team_id.as_deref() != Some(team) {
            return Err(conflict(
                "Choose the original Apple Developer team to update this app. No new App ID was requested.",
            ));
        }
        if custom.is_some_and(|id| id != old.signed_bundle_id) {
            return Err(conflict(
                "The Bundle ID conflicts with the installed app. Clear the custom Bundle ID to reuse the original.",
            ));
        }
        return Ok(Some(old));
    }
    let target = custom.map_or_else(|| team_scoped_bundle_id(source, team), str::to_owned);
    if previous_install(store, device, &target)?.is_some() {
        return Err(conflict(
            "This Bundle ID is already used by another app on this device.",
        ));
    }
    Ok(None)
}

#[derive(Default)]
pub(super) struct InstallJournal {
    current: Option<Installation>,
    previous: Option<Installation>,
    pub(super) started: Arc<AtomicBool>,
}

impl InstallJournal {
    pub(super) fn arm(&mut self, store: &StateStore, install: Installation) -> Result<(), QlError> {
        if self.current.is_none() {
            let known = if install.team_id.is_none() {
                previous_install(store, &install.device_udid, &install.signed_bundle_id)?.filter(
                    |old| {
                        old.signed_bundle_id
                            .eq_ignore_ascii_case(&install.signed_bundle_id)
                    },
                )
            } else {
                None
            };
            let entry = match known {
                Some(old) => Installation {
                    version: install.version,
                    ..old
                },
                None => install,
            };
            self.previous = store.begin_install(&entry)?;
            self.current = Some(entry);
        }
        Ok(())
    }
    pub(super) fn finish(
        self,
        store: &StateStore,
        result: Result<SideloadOutcome, QlError>,
        managed: bool,
        refresh: bool,
    ) -> Result<SideloadOutcome, QlError> {
        let Some(current) = self.current else {
            return result;
        };
        let mut outcome = result;
        let action = match &outcome {
            Ok(SideloadOutcome::Installed) => {
                if let Err(e) = store.commit_install(&current, managed) {
                    outcome = Ok(SideloadOutcome::InstalledWithoutRefresh(e));
                    "state_error"
                } else if refresh {
                    "refreshed"
                } else {
                    "installed"
                }
            }
            Ok(SideloadOutcome::InstalledWithoutRefresh(_)) => {
                let _ = store.commit_install(&current, false);
                "state_error"
            }
            // After the install request only an installd response proves that
            // the device kept its previous app. A lost route, a locked device or
            // a cancellation can arrive after installd already replaced it.
            Err(e)
                if self.started.load(Ordering::Acquire)
                    && e.raw_code.as_deref() != Some(ql_device::INSTALLD_VERDICT) =>
            {
                "unknown"
            }
            Err(_) => {
                let _ = store.rollback_install(&current, self.previous.as_ref());
                "failed"
            }
            _ => return outcome,
        };
        let reason = match &outcome {
            Err(e) | Ok(SideloadOutcome::InstalledWithoutRefresh(e)) => format!(" · {:?}", e.code),
            _ => String::new(),
        };
        let _ = store.append_history(
            &current.signed_bundle_id,
            action,
            &format!(
                "{} · {}{}",
                current.signed_bundle_id, current.version, reason
            ),
        );
        outcome
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn entry() -> Installation {
        Installation {
            device_udid: "phone".into(),
            original_bundle_id: "org.example.app".into(),
            signed_bundle_id: "org.saved.custom".into(),
            team_id: Some("TEAM".into()),
            extensions: BTreeMap::from([(
                "PlugIns/Share.appex".into(),
                "org.saved.custom.share".into(),
            )]),
            version: "1".into(),
            pending: false,
        }
    }

    #[test]
    fn manual_update_reuses_main_and_extension_ids_after_restart_without_refresh() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("state.db");
        {
            let store = StateStore::open(&db).unwrap();
            let mut journal = InstallJournal::default();
            journal.arm(&store, entry()).unwrap();
            journal
                .finish(&store, Ok(SideloadOutcome::Installed), false, false)
                .unwrap();
            assert!(store.list_managed_apps().unwrap().is_empty());
        }
        let store = StateStore::open(&db).unwrap();
        let saved = resolve_update(&store, "phone", "org.example.app", "TEAM", None)
            .unwrap()
            .unwrap();
        assert_eq!(saved, entry());
        assert_eq!(
            resolve_update(&store, "phone", "org.saved.custom", "TEAM", None).unwrap(),
            Some(entry())
        );
        assert!(resolve_update(&store, "phone", "org.example.app", "OTHER", None).is_err());
        assert!(
            resolve_update(
                &store,
                "phone",
                "org.example.app",
                "TEAM",
                Some("different")
            )
            .is_err()
        );
        assert!(
            resolve_update(
                &store,
                "phone",
                "org.other",
                "TEAM",
                Some("org.saved.custom")
            )
            .is_err()
        );
        let app = dir.path().join("Demo.app");
        let ext = app.join("PlugIns/Share.appex");
        std::fs::create_dir_all(&ext).unwrap();
        for (path, id) in [(&app, "org.example.app"), (&ext, "org.example.app.renamed")] {
            std::fs::write(path.join("Info.plist"),format!(r#"<plist version="1.0"><dict><key>CFBundleIdentifier</key><string>{id}</string><key>CFBundleVersion</key><string>2</string></dict></plist>"#)).unwrap();
        }
        let report = prepare_update(&app, "TEAM", false, Some(&saved)).unwrap();
        assert_eq!(report.bundle_id, saved.signed_bundle_id);
        assert_eq!(extension_ids(&report), saved.extensions);
    }

    #[test]
    fn direct_certificate_or_manual_replacement_keeps_identity_but_disables_the_old_source() {
        for manual_apple_id in [true, false] {
            let store = StateStore::open_in_memory().unwrap();
            let mut app = super::super::tests::sample_app("app", 2, "active", true);
            app.device_udid = "phone".into();
            app.original_bundle_id = entry().original_bundle_id;
            app.signed_bundle_id = entry().signed_bundle_id;
            app.team_id = "TEAM".into();
            store.upsert_managed_app(&app).unwrap();
            let mut update = entry();
            if !manual_apple_id {
                update.team_id = None;
            }
            let mut journal = InstallJournal::default();
            journal.arm(&store, update).unwrap();
            journal
                .finish(&store, Ok(SideloadOutcome::Installed), false, false)
                .unwrap();
            assert_eq!(
                store.managed_app(&app.id).unwrap().unwrap().status,
                "replaced"
            );
            let old = resolve_update(&store, "phone", "org.example.app", "TEAM", None)
                .unwrap()
                .unwrap();
            assert_eq!(old.signed_bundle_id, app.signed_bundle_id);
        }
    }

    #[test]
    fn disconnect_during_install_stays_pending_after_restart() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("state.db");
        let store = StateStore::open(&db).unwrap();
        let mut journal = InstallJournal::default();
        journal.arm(&store, entry()).unwrap();
        journal.started.store(true, Ordering::Release);
        assert!(
            journal
                .finish(
                    &store,
                    Err(QlError::new(
                        ErrorCode::DeviceTransportError,
                        "offline",
                        true
                    )),
                    false,
                    false
                )
                .is_err()
        );
        drop(store);
        let store = StateStore::open(&db).unwrap();
        assert!(store.installations().unwrap()[0].pending);
        assert_eq!(store.history().unwrap()[0].outcome, "unknown");
    }

    #[test]
    fn only_an_installd_verdict_rolls_back_a_started_install() {
        let uncertain = [
            QlError::new(ErrorCode::DeviceLocked, "device locked", true),
            QlError::new(ErrorCode::DeviceUntrusted, "pairing lost", false),
            QlError::new(ErrorCode::JobCancelled, "cancelled", false),
            QlError::new(ErrorCode::Internal, "join error", false),
        ];
        for error in uncertain {
            let store = StateStore::open_in_memory().unwrap();
            let mut journal = InstallJournal::default();
            journal.arm(&store, entry()).unwrap();
            journal.started.store(true, Ordering::Release);
            assert!(journal.finish(&store, Err(error), false, false).is_err());
            assert!(store.installations().unwrap()[0].pending);
            assert_eq!(store.history().unwrap()[0].outcome, "unknown");
        }

        let store = StateStore::open_in_memory().unwrap();
        let mut journal = InstallJournal::default();
        journal.arm(&store, entry()).unwrap();
        journal.started.store(true, Ordering::Release);
        let verdict = QlError::new(ErrorCode::DeviceInsufficientStorage, "no space", false)
            .with_raw_code(ql_device::INSTALLD_VERDICT);
        assert!(journal.finish(&store, Err(verdict), false, false).is_err());
        assert!(store.installations().unwrap().is_empty());
        assert_eq!(store.history().unwrap()[0].outcome, "failed");
    }

    #[test]
    fn installed_without_refresh_clears_pending_install_flag() {
        let store = StateStore::open_in_memory().unwrap();
        let mut journal = InstallJournal::default();
        journal.arm(&store, entry()).unwrap();
        assert!(store.installations().unwrap()[0].pending);
        let outcome = journal
            .finish(
                &store,
                Ok(SideloadOutcome::InstalledWithoutRefresh(QlError::new(
                    ErrorCode::EnvKeychainLocked,
                    "vault locked",
                    false,
                ))),
                true,
                false,
            )
            .unwrap();
        assert!(matches!(
            outcome,
            SideloadOutcome::InstalledWithoutRefresh(_)
        ));
        assert!(!store.installations().unwrap()[0].pending);
        assert_eq!(store.history().unwrap()[0].outcome, "state_error");
    }
}
