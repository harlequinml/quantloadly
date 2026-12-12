//! Owned refresh inputs and the managed-app publication boundary.

use super::*;
use std::os::unix::fs::OpenOptionsExt;

#[derive(Serialize, Deserialize)]
pub(super) struct SavedRecipe {
    #[serde(flatten)]
    pub(super) recipe: PatchRecipe,
    #[serde(default)]
    pub(super) custom_entitlements_path: Option<PathBuf>,
    #[serde(default)]
    pub(super) extension_ids: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub(super) cached_inputs: bool,
    #[serde(default)]
    pub(super) imported_key: Option<String>,
}

pub(super) struct StagedInputs {
    dir: tempfile::TempDir,
    _lease: std::fs::File,
}

impl StagedInputs {
    pub(super) fn stage(req: JobRequest) -> Result<(JobRequest, Self), QlError> {
        let root = ql_store::app_support_dir()?.join("managed-inputs");
        Self::copy(req, &root).map_err(|error| {
            QlError::new(
                ErrorCode::Internal,
                format!("Could not save inputs for Auto-Refresh: {error}"),
                true,
            )
        })
    }

    fn copy(mut req: JobRequest, root: &Path) -> std::io::Result<(JobRequest, Self)> {
        std::fs::create_dir_all(root)?;
        let dir = tempfile::Builder::new().prefix("job-").tempdir_in(root)?;
        let lease = open_lease(dir.path(), true)?;
        lease.lock()?;
        req.ipa_path = copy_input(&req.ipa_path, dir.path(), "ipa")?;
        for (index, tweak) in req.recipe.inject_tweaks.iter_mut().enumerate() {
            *tweak = copy_input(tweak, dir.path(), &format!("tweak-{index}"))?;
        }
        if !req.recipe.inject_tweaks.is_empty() {
            let runtime = req.recipe.hooking_runtime.as_deref().unwrap_or("ElleKit");
            let (_, source) = ql_ipa::resolve_hooking_runtime_dylib(
                runtime,
                req.recipe.hooking_runtime_path.as_deref(),
            );
            req.recipe.hooking_runtime_path = source
                .map(|source| copy_input(&source, dir.path(), "runtime"))
                .transpose()?;
        }
        if let Some(source) = &req.custom_entitlements_path {
            req.custom_entitlements_path = Some(copy_input(source, dir.path(), "entitlements")?);
        }
        Ok((req, Self { dir, _lease: lease }))
    }

    pub(super) fn publish(self) {
        let _ = self.dir.keep();
    }
}

fn copy_input(source: &Path, root: &Path, subdir: &str) -> std::io::Result<PathBuf> {
    let filename = source
        .file_name()
        .ok_or_else(|| std::io::Error::other("Missing input filename"))?;
    let folder = root.join(subdir);
    std::fs::create_dir(&folder)?;
    let dest = folder.join(filename);
    let mut input = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(source)?;
    if !input.metadata()?.is_file() {
        return Err(std::io::Error::other("Expected a regular input file"));
    }
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&dest)?;
    std::io::copy(&mut input, &mut output)?;
    output.sync_all()?;
    Ok(dest)
}

fn open_lease(dir: &Path, create: bool) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(create)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(dir.join(".lease"))
}

fn owned_group(ipa: &Path) -> Option<PathBuf> {
    let root = ql_store::app_support_dir()
        .ok()?
        .join("managed-inputs")
        .canonicalize()
        .ok()?;
    let group = ipa.parent()?.parent()?;
    if ipa.parent()?.file_name()? != "ipa" || group.parent()?.canonicalize().ok()? != root {
        return None;
    }
    if !group.file_name()?.to_str()?.starts_with("job-") || !group.symlink_metadata().ok()?.is_dir()
    {
        return None;
    }
    group.canonicalize().ok()
}

pub(super) fn pin_cached_inputs(ipa: &Path) -> Result<std::fs::File, QlError> {
    let lease = owned_group(ipa)
        .and_then(|group| open_lease(&group, false).ok())
        .filter(|lease| lease.try_lock_shared().is_ok());
    lease.ok_or_else(|| {
        QlError::new(
            ErrorCode::ManagedAppChanged,
            "The saved refresh inputs are no longer available for this app.",
            false,
        )
    })
}

fn reclaim_group(store: &StateStore, group: &Path) {
    let Ok(lease) = open_lease(group, false) else {
        return;
    };
    if lease.try_lock().is_err() {
        return;
    }
    if store.list_managed_apps().is_ok_and(|apps| {
        !apps
            .iter()
            .any(|app| owned_group(Path::new(&app.ipa_storage_path)).as_deref() == Some(group))
    }) {
        let _ = std::fs::remove_dir_all(group);
    }
}

/// Reclaims abandoned input groups after an interrupted install, keeping active leases and DB references.
pub fn sweep_managed_inputs(store: &StateStore) {
    let Ok(dir) = ql_store::app_support_dir() else {
        return;
    };
    if let Ok(root) = dir.join("managed-inputs").canonicalize()
        && let Ok(entries) = std::fs::read_dir(root)
    {
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_name().to_string_lossy().starts_with("job-")
                && path
                    .symlink_metadata()
                    .is_ok_and(|metadata| metadata.is_dir() && old(&metadata))
            {
                reclaim_group(store, &path);
            }
        }
    }
    if let Ok(entries) = std::fs::read_dir(dir.join("ipas"))
        && let Ok(apps) = store.list_managed_apps()
    {
        for entry in entries.flatten() {
            let path = entry.path();
            // Only the legacy cache producer's UUID-suffixed files qualify for scavenging.
            if path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .and_then(|stem| stem.rsplit_once('-'))
                .is_some_and(|(_, suffix)| suffix.len() == 32 && Uuid::parse_str(suffix).is_ok())
                && path.extension().is_some_and(|extension| extension == "ipa")
                && path
                    .symlink_metadata()
                    .is_ok_and(|metadata| metadata.is_file() && old(&metadata))
                && !apps
                    .iter()
                    .any(|app| Path::new(&app.ipa_storage_path) == path)
            {
                remove_owned_file(&path, "ipas");
            }
        }
    }
}

fn old(metadata: &std::fs::Metadata) -> bool {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.elapsed().ok())
        .is_some_and(|age| age.as_secs() >= 86_400)
}

/// Deletes a cache file only when it is a regular file directly inside Quantloadly's
/// own cache directory. Symlinks and arbitrary user paths are never followed.
fn remove_owned_file(path: &Path, subdir: &str) {
    let Ok(support) = ql_store::app_support_dir() else {
        return;
    };
    let Ok(dir) = support.join(subdir).canonicalize() else {
        return;
    };
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return;
    };
    if !metadata.file_type().is_file() {
        return;
    }
    let Ok(canonical) = path.canonicalize() else {
        return;
    };
    if canonical.parent() == Some(dir.as_path()) {
        let _ = std::fs::remove_file(canonical);
    }
}

/// Removes cache and icon files owned by `record` when no surviving managed app
/// references them. Safe to call after the row was deleted or just replaced.
pub(super) fn cleanup_managed_files(store: &StateStore, record: &ManagedAppRecord) {
    let Ok(apps) = store.list_managed_apps() else {
        return;
    };
    let ipa_path = Path::new(&record.ipa_storage_path);
    if !apps
        .iter()
        .any(|app| Path::new(&app.ipa_storage_path) == ipa_path)
    {
        if let Some(group) = owned_group(ipa_path) {
            reclaim_group(store, &group);
        } else {
            remove_owned_file(ipa_path, "ipas");
        }
    }
    if !apps.iter().any(|app| {
        app.original_bundle_id
            .eq_ignore_ascii_case(&record.original_bundle_id)
    }) {
        let icon = ql_store::app_support_dir().ok().map(|dir| {
            dir.join("icons").join(format!(
                "{}.png",
                sanitize_storage_key(&record.original_bundle_id)
            ))
        });
        if let Some(icon) = icon {
            remove_owned_file(&icon, "icons");
        }
    }
}

/// Deletes a managed-app row plus its retry marker and Quantloadly-owned files when
/// the last reference disappears. Repeating the call is a no-op.
pub fn remove_managed_app(store: &StateStore, id: &str) -> Result<(), QlError> {
    if let Some(record) = store.take_managed_app(id)? {
        cleanup_managed_files(store, &record);
    }
    Ok(())
}

/// Count only files belonging to this installation, without following symbolic links.
pub fn cached_bytes(app: &ManagedAppRecord) -> u64 {
    let path = Path::new(&app.ipa_storage_path);
    if let Some(group) = owned_group(path) {
        walkdir::WalkDir::new(group)
            .max_depth(2)
            .into_iter()
            .flatten()
            .filter(|entry| entry.file_type().is_file())
            .filter_map(|entry| entry.metadata().ok())
            .map(|m| m.len())
            .sum()
    } else {
        path.symlink_metadata()
            .ok()
            .filter(|m| m.is_file())
            .map_or(0, |m| m.len())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn staged_refresh_inputs_are_independent_and_discarded_on_failure() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("managed-inputs");
        let ipa = dir.path().join("Fixture.ipa");
        let tweak = dir.path().join("Fixture.dylib");
        let runtime = dir.path().join("Runtime.dylib");
        for path in [&ipa, &tweak, &runtime] {
            std::fs::write(path, path.file_name().unwrap().as_encoded_bytes()).unwrap();
        }
        let recipe = PatchRecipe {
            inject_tweaks: vec![tweak.clone()],
            hooking_runtime_path: Some(runtime.clone()),
            ..Default::default()
        };
        let request: JobRequest = serde_json::from_value(serde_json::json!({
            "ipa_path": ipa, "install_on_local_mac": false, "signing_mode": "apple_id_sideload",
            "export_signed": false, "recipe": recipe, "auto_refresh": true,
            "ignore_preflight_errors": false, "upload_chunk_mb": 1
        }))
        .unwrap();

        let (snapshot, staged) = StagedInputs::copy(request.clone(), &root).unwrap();
        assert!(snapshot.ipa_path.is_file());
        assert_eq!(
            snapshot.recipe.inject_tweaks[0].file_name(),
            tweak.file_name()
        );
        drop(staged);
        assert!(!snapshot.ipa_path.exists());

        let (snapshot, staged) = StagedInputs::copy(request.clone(), &root).unwrap();
        staged.publish();
        for path in [&ipa, &tweak, &runtime] {
            std::fs::remove_file(path).unwrap();
        }
        for path in [
            &snapshot.ipa_path,
            &snapshot.recipe.inject_tweaks[0],
            snapshot.recipe.hooking_runtime_path.as_ref().unwrap(),
        ] {
            assert_eq!(
                std::fs::read(path).unwrap(),
                path.file_name().unwrap().as_encoded_bytes()
            );
        }
        assert!(StagedInputs::copy(request, &root).is_err());
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
    }
}
