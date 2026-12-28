//! Preflight analyzer, §7.4 IPA modification pipeline, and pure-Rust Mach-O / `.deb` tweak injector.

pub mod archive;
pub mod deb;

use deb::extract_deb_dylibs;

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use base64::Engine;
use goblin::mach::{Mach, load_command::CommandVariant};
use plist::{Dictionary, Value};
use ql_types::{ErrorCode, QlError};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginInfo {
    pub name: String,
    pub bundle_id: String,
    pub relative_path: String,
    #[serde(default)]
    pub has_embedded_profile: bool,
    /// App Groups in the extension's original code signature. Informational
    /// only: the account is changed solely for groups the user requests.
    #[serde(default)]
    pub app_groups: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreflightReport {
    pub bundle_id: String,
    pub display_name: String,
    pub version: String,
    pub minimum_os_version: Option<String>,
    pub architectures: Vec<String>,
    pub has_arm64: bool,
    pub is_encrypted: bool,
    pub plugins: Vec<PluginInfo>,
    pub app_ids_required: usize,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
    #[serde(default)]
    pub icon_base64: Option<String>,
    /// App Groups in the main executable's original code signature.
    #[serde(default)]
    pub app_groups: Vec<String>,
}

/// Inspects an unpacked `.app` bundle, checking `Info.plist`, `PlugIns/*.appex`,
/// Mach-O architectures (`arm64`), and FairPlay encryption (`cryptid != 0`).
pub fn analyze_app_bundle(
    app_dir: &Path,
    ignore_preflight_errors: bool,
) -> Result<PreflightReport, QlError> {
    analyze_bundle(app_dir, ignore_preflight_errors, false)
}

fn analyze_bundle(
    app_dir: &Path,
    ignore_preflight_errors: bool,
    private_inspection: bool,
) -> Result<PreflightReport, QlError> {
    let info_path = app_dir.join("Info.plist");
    let info_val = Value::from_file(&info_path).map_err(|e| {
        QlError::new(
            ErrorCode::IpaInvalidPlist,
            format!("failed to parse Info.plist: {e}"),
            false,
        )
    })?;
    let dict = info_val.as_dictionary().ok_or_else(|| {
        QlError::new(
            ErrorCode::IpaInvalidPlist,
            "Info.plist root is not a dictionary",
            false,
        )
    })?;

    let bundle_id = dict
        .get("CFBundleIdentifier")
        .and_then(Value::as_string)
        .unwrap_or("unknown.bundle")
        .to_owned();
    let display_name = dict
        .get("CFBundleDisplayName")
        .or_else(|| dict.get("CFBundleName"))
        .and_then(Value::as_string)
        .unwrap_or(&bundle_id)
        .to_owned();
    let version = dict
        .get("CFBundleShortVersionString")
        .or_else(|| dict.get("CFBundleVersion"))
        .and_then(Value::as_string)
        .unwrap_or("1.0")
        .to_owned();
    let minimum_os_version = dict
        .get("MinimumOSVersion")
        .and_then(Value::as_string)
        .map(str::to_owned);
    let executable = dict
        .get("CFBundleExecutable")
        .and_then(Value::as_string)
        .unwrap_or("");

    let mut architectures = Vec::new();
    let mut is_encrypted = false;
    let mut warnings = Vec::new();
    let mut errors = Vec::new();
    let mut app_groups = Vec::new();

    if let Some(bin_path) = bundle_executable_path(app_dir, executable)?
        && let Some(bytes) = archive::Binary::read(&bin_path, private_inspection)
    {
        inspect_macho_bytes(bytes.as_ref(), &mut architectures, &mut is_encrypted)?;
        app_groups = signed_app_groups(bytes.as_ref());
    }

    let has_arm64 = architectures.iter().any(|a| a == "arm64");
    if !has_arm64 {
        let msg = "Main executable does not contain an arm64 slice".to_owned();
        if ignore_preflight_errors {
            warnings.push(format!("[weakened preflight] {msg}"));
        } else {
            errors.push(msg);
        }
    }
    if is_encrypted {
        let msg = "Main executable is FairPlay-encrypted (cryptid != 0); decrypting App Store DRM is not supported".to_owned();
        if ignore_preflight_errors {
            warnings.push(format!("[weakened preflight] {msg}"));
        } else {
            errors.push(msg);
        }
    }

    let plugins = discover_plugins_in(app_dir, private_inspection);
    let app_ids_required = 1 + plugins.len();
    let icon_base64 = extract_app_icon_base64(app_dir, dict);

    Ok(PreflightReport {
        bundle_id,
        display_name,
        version,
        minimum_os_version,
        architectures,
        has_arm64,
        is_encrypted,
        plugins,
        app_ids_required,
        warnings,
        errors,
        icon_base64,
        app_groups,
    })
}

fn bundle_executable_path(app_dir: &Path, name: &str) -> Result<Option<PathBuf>, QlError> {
    if name.is_empty() {
        return Ok(None);
    }
    let blocked = || {
        QlError::new(
            ErrorCode::IpaPathTraversalBlocked,
            "CFBundleExecutable must identify a regular file directly inside the app bundle",
            false,
        )
    };
    if Path::new(name).file_name() != Some(OsStr::new(name)) || name.contains(['\\', '\0']) {
        return Err(blocked());
    }

    let path = app_dir.join(name);
    match std::fs::symlink_metadata(&path) {
        Ok(metadata) if !metadata.is_file() => Err(blocked()),
        Ok(_) => Ok(Some(path)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Some(path)),
        Err(e) => Err(QlError::new(
            ErrorCode::IpaUnsupportedBundle,
            format!("cannot inspect the app executable: {e}"),
            false,
        )),
    }
}

fn collect_icon_prefixes(dict: &Dictionary) -> Vec<String> {
    let mut prefixes = Vec::new();
    for icons_key in ["CFBundleIcons", "CFBundleIcons~ipad"] {
        if let Some(primary) = dict
            .get(icons_key)
            .and_then(Value::as_dictionary)
            .and_then(|d| d.get("CFBundlePrimaryIcon"))
            .and_then(Value::as_dictionary)
        {
            if let Some(files) = primary.get("CFBundleIconFiles").and_then(Value::as_array) {
                for item in files {
                    if let Some(s) = item.as_string()
                        && !s.is_empty()
                    {
                        prefixes.push(s.to_ascii_lowercase());
                    }
                }
            }
            if let Some(name) = primary.get("CFBundleIconName").and_then(Value::as_string)
                && !name.is_empty()
            {
                prefixes.push(name.to_ascii_lowercase());
            }
        }
    }
    if let Some(files) = dict.get("CFBundleIconFiles").and_then(Value::as_array) {
        for item in files {
            if let Some(s) = item.as_string()
                && !s.is_empty()
            {
                prefixes.push(s.to_ascii_lowercase());
            }
        }
    }
    if let Some(file) = dict.get("CFBundleIconFile").and_then(Value::as_string)
        && !file.is_empty()
    {
        prefixes.push(file.to_ascii_lowercase());
    }
    prefixes
}

fn extract_app_icon_base64(app_dir: &Path, info_dict: &Dictionary) -> Option<String> {
    const MAX_ICON_BYTES: u64 = 4 * 1024 * 1024;
    let prefixes = collect_icon_prefixes(info_dict);

    let mut best_prefixed: Option<(u64, PathBuf)> = None;
    let mut best_fallback: Option<(u64, PathBuf)> = None;

    if let Ok(entries) = std::fs::read_dir(app_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(fname) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let lower = fname.to_ascii_lowercase();
            if !lower.ends_with(".png") || !path.is_file() {
                continue;
            }
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            if size == 0 || size > MAX_ICON_BYTES {
                continue;
            }
            if prefixes.iter().any(|p| lower.starts_with(p)) {
                if best_prefixed.as_ref().is_none_or(|(best, _)| size > *best) {
                    best_prefixed = Some((size, path));
                }
            } else if (lower.contains("appicon") || lower.starts_with("icon"))
                && best_fallback.as_ref().is_none_or(|(best, _)| size > *best)
            {
                best_fallback = Some((size, path));
            }
        }
    }

    let chosen = best_prefixed
        .or(best_fallback)
        .map(|(_, p)| p)
        .or_else(|| {
            let ipa_root = app_dir.parent().and_then(Path::parent)?;
            for name in ["iTunesArtwork@2x", "iTunesArtwork"] {
                let cand = ipa_root.join(name);
                if let Ok(meta) = std::fs::metadata(&cand)
                    && meta.is_file()
                    && meta.len() > 0
                    && meta.len() <= MAX_ICON_BYTES
                {
                    return Some(cand);
                }
            }
            None
        })?;

    let bytes = std::fs::read(chosen).ok()?;
    Some(base64::engine::general_purpose::STANDARD.encode(bytes))
}

fn inspect_macho_bytes(
    bytes: &[u8],
    architectures: &mut Vec<String>,
    is_encrypted: &mut bool,
) -> Result<(), QlError> {
    let mach = Mach::parse(bytes).map_err(|e| {
        QlError::new(
            ErrorCode::IpaUnsupportedBundle,
            format!("failed to parse Mach-O binary: {e}"),
            false,
        )
    })?;
    match mach {
        Mach::Binary(bin) => {
            record_macho_slice(&bin, architectures, is_encrypted);
        }
        Mach::Fat(fat) => {
            for idx in 0..fat.narches {
                if let Ok(goblin::mach::SingleArch::MachO(bin)) = fat.get(idx) {
                    record_macho_slice(&bin, architectures, is_encrypted);
                }
            }
        }
    }
    Ok(())
}

fn record_macho_slice(
    bin: &goblin::mach::MachO<'_>,
    architectures: &mut Vec<String>,
    is_encrypted: &mut bool,
) {
    let arch_name = match bin.header.cputype() {
        goblin::mach::cputype::CPU_TYPE_ARM64 => "arm64",
        goblin::mach::cputype::CPU_TYPE_ARM => "armv7",
        goblin::mach::cputype::CPU_TYPE_X86_64 => "x86_64",
        _ => "other",
    };
    if !architectures.iter().any(|a| a == arch_name) {
        architectures.push(arch_name.to_owned());
    }
    for lc in &bin.load_commands {
        match lc.command {
            CommandVariant::EncryptionInfo32(enc) if enc.cryptid != 0 => *is_encrypted = true,
            CommandVariant::EncryptionInfo64(enc) if enc.cryptid != 0 => *is_encrypted = true,
            _ => {}
        }
    }
}

/// Largest extension executable read to list its signed App Groups.
const MAX_GROUP_SCAN_BYTES: u64 = 256 * 1024 * 1024;
const ENTITLEMENTS_KEY: &str = "com.apple.security.application-groups";

fn bundle_app_groups(bundle: &Path, private_inspection: bool) -> Vec<String> {
    let executable = Value::from_file(bundle.join("Info.plist"))
        .ok()
        .and_then(|value| {
            value
                .as_dictionary()
                .and_then(|dict| dict.get("CFBundleExecutable"))
                .and_then(Value::as_string)
                .map(str::to_owned)
        });
    let Some(path) = executable
        .as_deref()
        .and_then(|name| bundle_executable_path(bundle, name).ok().flatten())
    else {
        return Vec::new();
    };
    if !std::fs::symlink_metadata(&path)
        .is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_GROUP_SCAN_BYTES)
    {
        return Vec::new();
    }
    archive::Binary::read(&path, private_inspection)
        .map(|bytes| signed_app_groups(bytes.as_ref()))
        .unwrap_or_default()
}

/// Lists App Groups from the entitlements blob of every Mach-O slice. Malformed
/// or unsigned input yields an empty list; this never fails an inspection.
pub fn signed_app_groups(bytes: &[u8]) -> Vec<String> {
    let mut groups: Vec<String> = Vec::new();
    let mut add_slice = |slice: &[u8]| {
        for group in slice_app_groups(slice) {
            if !groups.contains(&group) {
                groups.push(group);
            }
        }
    };
    match Mach::parse(bytes) {
        Ok(Mach::Binary(_)) => add_slice(bytes),
        Ok(Mach::Fat(fat)) => {
            if let Ok(arches) = fat.arches() {
                for arch in arches {
                    let start = arch.offset as usize;
                    if let Some(slice) = start
                        .checked_add(arch.size as usize)
                        .and_then(|end| bytes.get(start..end))
                    {
                        add_slice(slice);
                    }
                }
            }
        }
        Err(_) => {}
    }
    groups
}

fn slice_app_groups(slice: &[u8]) -> Vec<String> {
    const SUPERBLOB_MAGIC: u32 = 0xfade_0cc0;
    const ENTITLEMENTS_MAGIC: u32 = 0xfade_7171;
    let Ok(goblin::mach::MachO { load_commands, .. }) = goblin::mach::MachO::parse(slice, 0) else {
        return Vec::new();
    };
    let Some((offset, size)) = load_commands.iter().find_map(|lc| match lc.command {
        CommandVariant::CodeSignature(cs) => Some((cs.dataoff as usize, cs.datasize as usize)),
        _ => None,
    }) else {
        return Vec::new();
    };
    let Some(blob) = offset
        .checked_add(size)
        .and_then(|end| slice.get(offset..end))
    else {
        return Vec::new();
    };
    let read = |at: usize| -> Option<u32> {
        let bytes: [u8; 4] = blob.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(u32::from_be_bytes(bytes))
    };
    if read(0) != Some(SUPERBLOB_MAGIC) {
        return Vec::new();
    }
    let count = read(8).unwrap_or(0).min(64) as usize;
    for index in 0..count {
        let Some(entry_offset) = read(12 + index * 8 + 4).map(|v| v as usize) else {
            break;
        };
        if read(entry_offset) != Some(ENTITLEMENTS_MAGIC) {
            continue;
        }
        let Some(length) = read(entry_offset + 4).map(|v| v as usize) else {
            break;
        };
        let Some(xml) = length
            .checked_sub(8)
            .and_then(|body| blob.get(entry_offset + 8..entry_offset + 8 + body))
        else {
            break;
        };
        let Ok(entitlements) = plist::from_bytes::<plist::Dictionary>(xml) else {
            break;
        };
        return entitlements
            .get(ENTITLEMENTS_KEY)
            .and_then(Value::as_array)
            .map(|groups| {
                groups
                    .iter()
                    .filter_map(Value::as_string)
                    .filter(|group| group.starts_with("group."))
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
    }
    Vec::new()
}

fn discover_plugins(app_dir: &Path) -> Vec<PluginInfo> {
    discover_plugins_in(app_dir, false)
}

fn discover_plugins_in(app_dir: &Path, private_inspection: bool) -> Vec<PluginInfo> {
    let mut plugins = Vec::new();
    for subtree in ["PlugIns", "Watch", "Extensions", "AppClips"] {
        let root = app_dir.join(subtree);
        if !std::fs::symlink_metadata(&root).is_ok_and(|meta| meta.is_dir()) {
            continue;
        }
        for entry in walkdir::WalkDir::new(&root)
            .min_depth(1)
            .into_iter()
            .filter_map(Result::ok)
        {
            let path = entry.path();
            if !entry.file_type().is_dir()
                || !(path.extension().is_some_and(|ext| ext == "appex")
                    || (matches!(subtree, "Watch" | "AppClips")
                        && path.extension().is_some_and(|ext| ext == "app")))
            {
                continue;
            }
            let Some(relative) = path.strip_prefix(app_dir).ok().and_then(Path::to_str) else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            let bundle_id = Value::from_file(path.join("Info.plist"))
                .ok()
                .and_then(|value| {
                    value
                        .as_dictionary()
                        .and_then(|dict| dict.get("CFBundleIdentifier"))
                        .and_then(Value::as_string)
                        .map(str::to_owned)
                })
                .unwrap_or_default();
            let app_groups = bundle_app_groups(path, private_inspection);
            plugins.push(PluginInfo {
                name,
                bundle_id,
                relative_path: relative.to_owned(),
                has_embedded_profile: path
                    .join("embedded.mobileprovision")
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_file() && m.len() > 0),
                app_groups,
            });
        }
    }
    plugins
}

/// Only previously discovered bundles can receive a saved identifier.
pub fn restore_extension_ids(app: &Path, ids: &BTreeMap<String, String>) -> Result<(), QlError> {
    let invalid = |e: plist::Error| QlError::new(ErrorCode::IpaInvalidPlist, e.to_string(), false);
    for ext in discover_plugins(app) {
        if let Some(saved) = ids.get(&ext.relative_path)
            && *saved != ext.bundle_id
        {
            let path = app.join(ext.relative_path).join("Info.plist");
            let mut info = Value::from_file(&path).map_err(invalid)?;
            info.as_dictionary_mut()
                .ok_or_else(|| {
                    QlError::new(
                        ErrorCode::IpaInvalidPlist,
                        "Invalid extension metadata",
                        false,
                    )
                })?
                .insert("CFBundleIdentifier".into(), Value::String(saved.clone()));
            info.to_file_xml(path).map_err(invalid)?;
        }
    }
    Ok(())
}

/// Complete §7.4 IPA modification recipe (persisted in SQLite for background auto-refresh).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PatchRecipe {
    #[serde(default)]
    pub app_groups: Vec<String>,
    pub custom_name: Option<String>,
    pub custom_version: Option<String>,
    pub custom_bundle_id: Option<String>,
    pub enable_file_sharing: bool,
    pub remove_device_limitations: bool,
    #[serde(default)]
    pub support_older_ios: bool,
    pub remove_all_plugins: bool,
    pub remove_plugins: Vec<String>,
    pub info_plist_overrides: BTreeMap<String, serde_json::Value>,
    pub info_plist_removals: Vec<String>,
    pub inject_tweaks: Vec<PathBuf>,
    #[serde(default)]
    pub hooking_runtime: Option<String>,
    #[serde(default)]
    pub hooking_runtime_path: Option<PathBuf>,
}

/// Reads a compiled (binary or XML) or plain-text strings file.
fn read_strings(path: &Path) -> Option<Value> {
    if !std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file()) {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let compiled = Value::from_reader(Cursor::new(&bytes)).ok();
    if let Some(strings @ Value::Dictionary(_)) = compiled {
        return Some(strings);
    }
    // Plain text is an old-style property list without the outer braces.
    let text = std::str::from_utf8(&bytes).ok()?;
    Value::from_reader_ascii(Cursor::new(format!("{{{text}\n}}"))).ok()
}

/// Replaces the translations of `names`. iOS prefers them to `Info.plist`, so without this
/// a new name would not show up in any language that translates the old one.
fn rename_translations(app_dir: &Path, names: &[(&str, Value)]) -> Result<(), QlError> {
    let failed = |e: &dyn std::fmt::Display| {
        QlError::new(
            ErrorCode::IpaInvalidPlist,
            format!("failed to rename a translation: {e}"),
            false,
        )
    };
    if names.is_empty() {
        return Ok(());
    }
    for entry in std::fs::read_dir(app_dir).map_err(|e| failed(&e))? {
        let folder = entry.map_err(|e| failed(&e))?.path();
        if folder.extension() != Some(OsStr::new("lproj")) {
            continue;
        }
        let path = folder.join("InfoPlist.strings");
        let Some(mut strings) = read_strings(&path) else {
            continue;
        };
        let mut renamed = false;
        if let Some(translations) = strings.as_dictionary_mut() {
            for (key, name) in names {
                if let Some(translation) = translations.get_mut(key) {
                    *translation = name.clone();
                    renamed = true;
                }
            }
        }
        if renamed {
            strings.to_file_binary(&path).map_err(|e| failed(&e))?;
        }
    }
    Ok(())
}

/// Applies all §7.4 modifications to an unpacked `.app` bundle.
pub fn apply_patch_recipe(app_dir: &Path, recipe: &PatchRecipe) -> Result<Vec<String>, QlError> {
    let mut notes = Vec::new();
    let info_path = app_dir.join("Info.plist");
    let mut info_val = Value::from_file(&info_path).map_err(|e| {
        QlError::new(
            ErrorCode::IpaInvalidPlist,
            format!("failed to read Info.plist: {e}"),
            false,
        )
    })?;
    let dict = info_val.as_dictionary_mut().ok_or_else(|| {
        QlError::new(
            ErrorCode::IpaInvalidPlist,
            "Info.plist root is not a dictionary",
            false,
        )
    })?;

    let old_bundle_id = dict
        .get("CFBundleIdentifier")
        .and_then(Value::as_string)
        .unwrap_or("")
        .to_owned();

    if let Some(name) = &recipe.custom_name {
        dict.insert(
            "CFBundleDisplayName".to_owned(),
            Value::String(name.clone()),
        );
        dict.insert("CFBundleName".to_owned(), Value::String(name.clone()));
    }
    if let Some(ver) = &recipe.custom_version {
        dict.insert(
            "CFBundleShortVersionString".to_owned(),
            Value::String(ver.clone()),
        );
        dict.insert("CFBundleVersion".to_owned(), Value::String(ver.clone()));
    }
    if recipe.enable_file_sharing {
        dict.insert("UIFileSharingEnabled".to_owned(), Value::Boolean(true));
        dict.insert(
            "LSSupportsOpeningDocumentsInPlace".to_owned(),
            Value::Boolean(true),
        );
    }
    if recipe.remove_device_limitations {
        dict.remove("UISupportedDevices");
        dict.remove("UIRequiredDeviceCapabilities");
        dict.insert(
            "UIDeviceFamily".to_owned(),
            Value::Array(vec![Value::Integer(1.into()), Value::Integer(2.into())]),
        );
    }
    if recipe.support_older_ios {
        dict.insert(
            "MinimumOSVersion".to_owned(),
            Value::String("7.0".to_owned()),
        );
    }
    if let Some(new_bid) = &recipe.custom_bundle_id {
        dict.insert(
            "CFBundleIdentifier".to_owned(),
            Value::String(new_bid.clone()),
        );
    }
    for (k, v) in &recipe.info_plist_overrides {
        dict.insert(k.clone(), json_to_plist(v));
    }
    for k in &recipe.info_plist_removals {
        dict.remove(k);
    }

    let executable = dict
        .get("CFBundleExecutable")
        .and_then(Value::as_string)
        .unwrap_or("")
        .to_owned();

    let executable_path = bundle_executable_path(app_dir, &executable)?;

    let names: Vec<(&str, Value)> = ["CFBundleDisplayName", "CFBundleName"]
        .into_iter()
        .filter(|key| {
            recipe.custom_name.is_some() || recipe.info_plist_overrides.contains_key(*key)
        })
        .filter_map(|key| Some((key, dict.get(key)?.clone())))
        .collect();
    rename_translations(app_dir, &names)?;

    info_val.to_file_xml(&info_path).map_err(|e| {
        QlError::new(
            ErrorCode::IpaInvalidPlist,
            format!("failed to write patched Info.plist: {e}"),
            false,
        )
    })?;

    // Only remove paths discovered as extension, Watch, or App Clip bundles.
    if recipe.remove_all_plugins {
        for directory in ["PlugIns", "Watch", "Extensions", "AppClips"] {
            let root = app_dir.join(directory);
            if std::fs::symlink_metadata(&root).is_ok_and(|meta| meta.is_dir()) {
                std::fs::remove_dir_all(&root).map_err(macho_header_error)?;
                notes.push(format!("Removed all {directory} bundles"));
            }
        }
    } else if !recipe.remove_plugins.is_empty() {
        let known = discover_plugins(app_dir);
        for requested in &recipe.remove_plugins {
            if !known
                .iter()
                .any(|plugin| &plugin.relative_path == requested)
            {
                return Err(QlError::new(
                    ErrorCode::IpaPathTraversalBlocked,
                    "removal requires a known extension or Watch bundle",
                    false,
                ));
            }
        }
        for requested in &recipe.remove_plugins {
            let target = app_dir.join(requested);
            match std::fs::remove_dir_all(target) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => {
                    return Err(QlError::new(
                        ErrorCode::Internal,
                        format!("failed removing extension: {err}"),
                        false,
                    ));
                }
            }
        }
    }

    // Cascade Bundle ID changes to remaining plugins, Watch apps, and App Clips on `.` boundaries.
    if let Some(new_bid) = &recipe.custom_bundle_id
        && !old_bundle_id.is_empty()
    {
        for plugin in discover_plugins(app_dir) {
            let ext_plist = app_dir.join(&plugin.relative_path).join("Info.plist");
            if let Ok(mut v) = Value::from_file(&ext_plist)
                && let Some(d) = v.as_dictionary_mut()
            {
                let mut plist_dirty = false;
                for key in [
                    "CFBundleIdentifier",
                    "WKCompanionAppBundleIdentifier",
                    "WKAppBundleIdentifier",
                ] {
                    if let Some(existing) = d.get(key).and_then(Value::as_string)
                        && let Some(updated) =
                            rewrite_cascaded_bundle_id(existing, &old_bundle_id, new_bid)
                    {
                        d.insert(key.to_owned(), Value::String(updated));
                        plist_dirty = true;
                    }
                }
                if plist_dirty {
                    v.to_file_xml(&ext_plist).map_err(|e| {
                        QlError::new(ErrorCode::IpaInvalidPlist, e.to_string(), false)
                    })?;
                }
            }
        }
    }

    // Tweak injection (.dylib / .deb) + hooking runtime wiring
    if !recipe.inject_tweaks.is_empty() {
        if let Some(bin_path) = executable_path {
            ensure_lc_rpath(&bin_path, "@executable_path/Frameworks")?;
        }
        let mut injected_dylibs = Vec::new();
        for tweak_path in &recipe.inject_tweaks {
            let names = inject_tweak(app_dir, &executable, tweak_path)?;
            injected_dylibs.extend(names);
            notes.push(format!("Injected tweak {}", tweak_path.display()));
        }

        let runtime_choice = recipe.hooking_runtime.as_deref().unwrap_or("ElleKit");
        let (runtime_filename, runtime_src) =
            resolve_hooking_runtime_dylib(runtime_choice, recipe.hooking_runtime_path.as_deref());
        let target_install_name = format!("@rpath/{runtime_filename}");
        let frameworks_dir = app_dir.join("Frameworks");

        let mut any_needs_runtime = false;
        let mut needing_tweak = String::new();
        for name in &injected_dylibs {
            let dylib_path = frameworks_dir.join(name);
            if rewrite_tweak_substrate_deps(&dylib_path, &target_install_name)? {
                any_needs_runtime = true;
                if needing_tweak.is_empty() {
                    needing_tweak = name.clone();
                }
            }
        }

        if any_needs_runtime {
            if let Some(src) = runtime_src {
                ensure_arm64_library(&src, &runtime_filename)?;
                copy_writable(&src, &frameworks_dir.join(&runtime_filename)).map_err(|e| {
                    QlError::new(
                        ErrorCode::Internal,
                        format!("failed copying hooking runtime {}: {e}", src.display()),
                        false,
                    )
                })?;
                notes.push(format!("Bundled hooking runtime {runtime_filename}"));
            } else {
                return Err(QlError::new(
                    ErrorCode::IpaUnsupportedBundle,
                    format!(
                        "Tweak '{needing_tweak}' requires hooking runtime '{runtime_filename}'. \
                         Select a local .dylib in Advanced options → Tweak runtime, or place \
                         '{runtime_filename}' in ~/Library/Application Support/Quantloadly/runtimes/."
                    ),
                    false,
                ));
            }
        }
    }

    // Lower Mach-O minos (LC_BUILD_VERSION / LC_VERSION_MIN_IPHONEOS) and PlugIns MinimumOSVersion
    if recipe.support_older_ios {
        for plugin in discover_plugins(app_dir) {
            let ext_plist = app_dir.join(&plugin.relative_path).join("Info.plist");
            if let Ok(mut v) = Value::from_file(&ext_plist)
                && let Some(d) = v.as_dictionary_mut()
            {
                d.insert(
                    "MinimumOSVersion".to_owned(),
                    Value::String("7.0".to_owned()),
                );
                v.to_file_xml(&ext_plist)
                    .map_err(|e| QlError::new(ErrorCode::IpaInvalidPlist, e.to_string(), false))?;
            }
        }
        let mut patched_bins = 0usize;
        for entry in walkdir::WalkDir::new(app_dir).into_iter().flatten() {
            if entry.file_type().is_file()
                && patch_macho_minos(entry.path(), 7, 0, 0).unwrap_or(false)
            {
                patched_bins += 1;
            }
        }
        notes.push(format!(
            "Lowered MinimumOSVersion & Mach-O minos to 7.0 across {patched_bins} binary(ies)"
        ));
    }

    Ok(notes)
}

fn json_to_plist(v: &serde_json::Value) -> Value {
    match v {
        serde_json::Value::Null => Value::String(String::new()),
        serde_json::Value::Bool(b) => Value::Boolean(*b),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Value::Integer(i.into())
            } else {
                Value::Real(n.as_f64().unwrap_or(0.0))
            }
        }
        serde_json::Value::String(s) => Value::String(s.clone()),
        serde_json::Value::Array(arr) => Value::Array(arr.iter().map(json_to_plist).collect()),
        serde_json::Value::Object(map) => {
            let mut d = Dictionary::new();
            for (k, val) in map {
                d.insert(k.clone(), json_to_plist(val));
            }
            Value::Dictionary(d)
        }
    }
}

/// Resolves the canonical `.dylib` filename and optional on-disk source path for a hooking runtime.
#[must_use]
pub fn resolve_hooking_runtime_dylib(
    runtime_name: &str,
    custom_path: Option<&Path>,
) -> (String, Option<PathBuf>) {
    let filename = match runtime_name {
        "Substitute" => "libsubstitute.dylib",
        "CydiaSubstrate" => "CydiaSubstrate.dylib",
        _ => "libellekit.dylib",
    };
    if let Some(p) = custom_path
        && p.is_file()
    {
        return (filename.to_owned(), Some(p.to_path_buf()));
    }
    if let Some(home) = std::env::var_os("HOME") {
        let cached = PathBuf::from(home)
            .join("Library/Application Support/Quantloadly/runtimes")
            .join(filename);
        if cached.is_file() {
            return (filename.to_owned(), Some(cached));
        }
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(macos_dir) = exe.parent()
    {
        let bundled = macos_dir.join("../Resources/Runtimes").join(filename);
        if bundled.is_file() {
            return (filename.to_owned(), Some(bundled));
        }
    }
    (filename.to_owned(), None)
}

/// Injects a `.dylib` or `.deb` tweak into `app_dir/Frameworks/` and appends an `LC_LOAD_DYLIB`
/// load command (`@rpath/<name>.dylib`) to the main `arm64` Mach-O executable in pure Rust.
/// Returns the filenames of injected `.dylib` files inside `Frameworks/`.
pub fn inject_tweak(
    app_dir: &Path,
    executable: &str,
    tweak_path: &Path,
) -> Result<Vec<String>, QlError> {
    let executable_path = bundle_executable_path(app_dir, executable)?;
    let frameworks_dir = app_dir.join("Frameworks");
    std::fs::create_dir_all(&frameworks_dir).map_err(|e| {
        QlError::new(
            ErrorCode::Internal,
            format!("failed to create Frameworks dir: {e}"),
            false,
        )
    })?;

    let ext = tweak_path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let mut dylib_names = Vec::new();
    if ext == "dylib" {
        let name = tweak_path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| {
                QlError::new(
                    ErrorCode::IpaUnsupportedBundle,
                    "invalid dylib filename",
                    false,
                )
            })?
            .to_owned();
        let destination = frameworks_dir.join(&name);
        if destination.symlink_metadata().is_ok() {
            // Applying the same tweak twice is harmless; replacing a different
            // library the app already ships is not.
            let identical = std::fs::read(&destination)
                .ok()
                .zip(std::fs::read(tweak_path).ok())
                .is_some_and(|(existing, tweak)| existing == tweak);
            if !identical {
                return Err(QlError::new(
                    ErrorCode::IpaUnsupportedBundle,
                    format!("'{name}' already exists in the app and differs from the tweak"),
                    false,
                ));
            }
        } else {
            copy_writable(tweak_path, &destination).map_err(|e| {
                QlError::new(
                    ErrorCode::Internal,
                    format!("failed to copy dylib: {e}"),
                    false,
                )
            })?;
        }
        dylib_names.push(name);
    } else if ext == "deb" {
        let extracted = extract_deb_dylibs(tweak_path, &frameworks_dir)?;
        dylib_names.extend(extracted);
    } else {
        return Err(QlError::new(
            ErrorCode::IpaUnsupportedBundle,
            format!("unsupported tweak extension '.{ext}'"),
            false,
        ));
    }

    for dylib in &dylib_names {
        ensure_arm64_library(&frameworks_dir.join(dylib), dylib)?;
    }

    if let Some(bin_path) = executable_path {
        for dylib in &dylib_names {
            let load_path = format!("@rpath/{dylib}");
            inject_lc_load_dylib(&bin_path, &load_path)?;
        }
    }
    Ok(dylib_names)
}

/// Copies a library that is rewritten later. A copy keeps the permissions of its
/// source, and the source can be read-only.
fn copy_writable(source: &Path, destination: &Path) -> std::io::Result<()> {
    std::fs::copy(source, destination)?;
    let mode = destination.metadata()?.permissions().mode();
    std::fs::set_permissions(destination, std::fs::Permissions::from_mode(mode | 0o600))
}

/// A library without an arm64 slice would stop the app at launch, so it is
/// rejected before any load command is added.
fn ensure_arm64_library(path: &Path, name: &str) -> Result<(), QlError> {
    let unsupported = || {
        QlError::new(
            ErrorCode::IpaUnsupportedBundle,
            format!("Tweak library '{name}' has no arm64 code and cannot run on iPhone or iPad."),
            false,
        )
    };
    let mut file = std::fs::File::open(path).map_err(|_| unsupported())?;
    let size = file.metadata().map_err(|_| unsupported())?.len();
    match find_arm64_slices_in(&mut file, size) {
        Ok(slices) if !slices.is_empty() => Ok(()),
        _ => Err(unsupported()),
    }
}

fn rewrite_cascaded_bundle_id(existing: &str, old_base: &str, new_base: &str) -> Option<String> {
    let old_len = old_base.len();
    if existing.len() < old_len
        || !existing
            .get(..old_len)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(old_base))
    {
        return None;
    }
    let suffix = &existing[old_len..];
    (suffix.is_empty() || suffix.starts_with('.')).then(|| format!("{new_base}{suffix}"))
}

fn find_arm64_slices(data: &[u8]) -> Result<Vec<(usize, usize)>, QlError> {
    find_arm64_slices_in(&mut Cursor::new(data), data.len() as u64)
        .map(|slices| {
            slices
                .into_iter()
                .map(|(offset, size)| (offset as usize, size as usize))
                .collect()
        })
        .map_err(|e| QlError::new(ErrorCode::IpaUnsupportedBundle, e.to_string(), false))
}

fn find_arm64_slices_in(
    source: &mut (impl Read + Seek),
    file_size: u64,
) -> std::io::Result<Vec<(u64, u64)>> {
    const CPU_TYPE_ARM64: u32 = 0x0100_000c;
    const MACH_HEADER: u64 = 32;
    let invalid = || {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "invalid arm64 Mach-O slice",
        )
    };
    let mut header = [0; 8];
    let mut read_header = |source: &mut dyn Read| -> std::io::Result<[u8; 8]> {
        source.read_exact(&mut header)?;
        Ok(header)
    };
    let header = read_header(source)?;
    let is_arm64 = |header: [u8; 8]| {
        header[..4] == 0xfeed_facfu32.to_le_bytes() && header[4..] == CPU_TYPE_ARM64.to_le_bytes()
    };
    if file_size >= MACH_HEADER && is_arm64(header) {
        return Ok(vec![(0, file_size)]);
    }

    let arch_size = match &header[..4] {
        [0xca, 0xfe, 0xba, 0xbe] => 20,
        [0xca, 0xfe, 0xba, 0xbf] => 32,
        _ => return Err(invalid()),
    };
    let count = u32::from_be_bytes(header[4..].try_into().map_err(|_| invalid())?);
    let table_end = 8 + u64::from(count) * arch_size;
    if count > 128 || table_end > file_size {
        return Err(invalid());
    }

    let mut slices = Vec::new();
    let mut arch = [0; 32];
    for index in 0..count {
        source.seek(SeekFrom::Start(8 + u64::from(index) * arch_size))?;
        source.read_exact(&mut arch[..arch_size as usize])?;
        if arch[..4] != CPU_TYPE_ARM64.to_be_bytes() {
            continue;
        }
        let (offset, size) = if arch_size == 20 {
            let field = |range: std::ops::Range<usize>| {
                arch[range]
                    .try_into()
                    .map(u32::from_be_bytes)
                    .map(u64::from)
                    .map_err(|_| invalid())
            };
            (field(8..12)?, field(12..16)?)
        } else {
            let field = |range: std::ops::Range<usize>| {
                arch[range]
                    .try_into()
                    .map(u64::from_be_bytes)
                    .map_err(|_| invalid())
            };
            (field(8..16)?, field(16..24)?)
        };
        if size >= MACH_HEADER
            && offset >= table_end
            && offset.checked_add(size).is_some_and(|end| end <= file_size)
        {
            source.seek(SeekFrom::Start(offset))?;
            if is_arm64(read_header(source)?) {
                slices.push((offset, size));
            }
        }
    }
    if slices.is_empty() {
        return Err(invalid());
    }
    Ok(slices)
}

fn read_lc_cstr(cmd_bytes: &[u8], str_offset: usize) -> Option<String> {
    if str_offset >= cmd_bytes.len() {
        return None;
    }
    let tail = &cmd_bytes[str_offset..];
    let end = tail.iter().position(|&b| b == 0).unwrap_or(tail.len());
    std::str::from_utf8(&tail[..end]).ok().map(str::to_owned)
}

/// Adds a dylib load command to an arm64 Mach-O without overwriting mapped file data.
pub fn inject_lc_load_dylib(binary_path: &Path, dylib_install_path: &str) -> Result<(), QlError> {
    append_string_command(binary_path, 0x0c, Some(0x8000_0018), 24, dylib_install_path)
}

/// Ensures `LC_RPATH` with `rpath` exists in the arm64 slice.
pub fn ensure_lc_rpath(binary_path: &Path, rpath: &str) -> Result<(), QlError> {
    append_string_command(binary_path, 0x8000_001c, None, 12, rpath)
}

fn append_string_command(
    binary: &Path,
    kind: u32,
    alternate: Option<u32>,
    string_offset: usize,
    path: &str,
) -> Result<(), QlError> {
    let mut data = std::fs::read(binary).map_err(macho_header_error)?;
    let slices = find_arm64_slices(&data)?;
    if path.contains('\0') {
        return Err(macho_header_error("invalid NUL in load command path"));
    }
    let mut modified_any = false;
    for (slice_start, len) in slices {
        let slice = &mut data[slice_start..slice_start + len];
        let load_count =
            read_u32(slice, 16).ok_or_else(|| macho_header_error("missing load command count"))?;
        let command_bytes = read_u32(slice, 20)
            .ok_or_else(|| macho_header_error("missing load command size"))?
            as usize;
        let mut cursor = 32;
        let mut data_start = len;
        let commands_end = cursor + command_bytes;
        if commands_end > len || load_count as usize > command_bytes / 8 {
            return Err(macho_header_error("invalid load command metadata"));
        }
        let mut already_present = false;
        for _ in 0..load_count {
            let kind_existing = read_u32(slice, cursor)
                .ok_or_else(|| macho_header_error("truncated load command"))?;
            let size = read_u32(slice, cursor + 4)
                .ok_or_else(|| macho_header_error("truncated load command size"))?
                as usize;
            if size < 8 || !size.is_multiple_of(8) || cursor + size > commands_end {
                return Err(macho_header_error("invalid load command size"));
            }
            let command = &slice[cursor..cursor + size];
            if (kind_existing == kind || alternate == Some(kind_existing))
                && let Some(offset) = read_u32(command, 8).map(|offset| offset as usize)
                && offset >= string_offset
                && read_lc_cstr(command, offset).as_deref() == Some(path)
            {
                already_present = true;
                break;
            }
            if kind_existing == 0x19 {
                data_start = data_start.min(first_segment_data(command, len)?);
            }
            cursor += size;
        }
        if already_present {
            continue;
        }
        if cursor != commands_end {
            return Err(macho_header_error(
                "load command count does not match its recorded size",
            ));
        }

        let command_size = (string_offset + path.len() + 1).next_multiple_of(8);
        let end = commands_end + command_size;
        if end > data_start || end > len || slice[commands_end..end].iter().any(|&byte| byte != 0) {
            return Err(macho_header_error(
                "insufficient Mach-O header padding before section data",
            ));
        }
        let next_count = load_count
            .checked_add(1)
            .ok_or_else(|| macho_header_error("load command count overflow"))?;
        let next_size = u32::try_from(command_bytes + command_size)
            .map_err(|_| macho_header_error("load command size overflow"))?;
        let command_size = u32::try_from(command_size).map_err(macho_header_error)?;
        let command = &mut slice[commands_end..end];
        command[0..4].copy_from_slice(&kind.to_le_bytes());
        command[4..8].copy_from_slice(&command_size.to_le_bytes());
        command[8..12].copy_from_slice(&(string_offset as u32).to_le_bytes());
        if kind == 0x0c {
            command[12..16].copy_from_slice(&2u32.to_le_bytes());
            command[16..20].copy_from_slice(&0x0001_0000u32.to_le_bytes());
            command[20..24].copy_from_slice(&0x0001_0000u32.to_le_bytes());
        }
        command[string_offset..string_offset + path.len()].copy_from_slice(path.as_bytes());
        slice[16..20].copy_from_slice(&next_count.to_le_bytes());
        slice[20..24].copy_from_slice(&next_size.to_le_bytes());
        modified_any = true;
    }
    if modified_any {
        std::fs::write(binary, data).map_err(macho_header_error)?;
    }
    Ok(())
}

fn read_u32(data: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        data.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

fn first_segment_data(segment: &[u8], len: usize) -> Result<usize, QlError> {
    let invalid = || macho_header_error("malformed Mach-O segment");
    let fileoff = segment
        .get(40..48)
        .and_then(|bytes| bytes.try_into().ok())
        .map(u64::from_le_bytes)
        .ok_or_else(invalid)?;
    let mut start = usize::try_from(fileoff)
        .ok()
        .filter(|off| *off != 0)
        .unwrap_or(len);
    let count = read_u32(segment, 64).ok_or_else(invalid)? as usize;
    let sections = segment.get(72..).ok_or_else(invalid)?;
    if count > sections.len() / 80 {
        return Err(invalid());
    }
    for section in sections.as_chunks::<80>().0.iter().take(count) {
        let offset = read_u32(section, 48).ok_or_else(invalid)? as usize;
        if offset != 0 {
            start = start.min(offset);
        }
    }
    Ok(start)
}

fn macho_header_error(error: impl std::fmt::Display) -> QlError {
    QlError::new(
        ErrorCode::IpaUnsupportedBundle,
        format!("Mach-O modification: {error}"),
        false,
    )
}

fn is_substrate_dep_path(path: &str) -> bool {
    const SUBSTRATE_PATHS: &[&str] = &[
        "/Library/Frameworks/CydiaSubstrate.framework/CydiaSubstrate",
        "/usr/lib/libsubstrate.dylib",
        "/usr/lib/libsubstitute.dylib",
        "/usr/lib/TweakInject.dylib",
        "/usr/lib/libellekit.dylib",
        "@rpath/CydiaSubstrate.framework/CydiaSubstrate",
        "@executable_path/Frameworks/CydiaSubstrate.framework/CydiaSubstrate",
        "@rpath/libsubstrate.dylib",
        "@rpath/libsubstitute.dylib",
        "@rpath/libellekit.dylib",
        "@rpath/CydiaSubstrate.dylib",
    ];
    let normalized = path.strip_prefix("/var/jb").unwrap_or(path);
    SUBSTRATE_PATHS.contains(&normalized)
}

/// Rewrites known Substrate / Substitute / ElleKit dylib load commands (rootful and rootless
/// `/var/jb/...`) across every arm64/arm64e slice to `target_install_name`. Returns `Ok(true)` if
/// any dependency matched.
pub fn rewrite_tweak_substrate_deps(
    dylib_path: &Path,
    target_install_name: &str,
) -> Result<bool, QlError> {
    const LC_LOAD_DYLIB: u32 = 0x0000_000c;
    const LC_LOAD_WEAK_DYLIB: u32 = 0x8000_0018;
    const LC_REEXPORT_DYLIB: u32 = 0x8000_001f;
    const LC_LOAD_UPWARD_DYLIB: u32 = 0x8000_0023;
    const HEADER_SIZE_64: usize = 32;

    if target_install_name.as_bytes().contains(&0) {
        return Err(macho_header_error(
            "invalid NUL in replacement install name",
        ));
    }

    let mut data = std::fs::read(dylib_path).map_err(|e| {
        QlError::new(
            ErrorCode::IpaUnsupportedBundle,
            format!("failed reading tweak dylib: {e}"),
            false,
        )
    })?;
    let Ok(slices) = find_arm64_slices(&data) else {
        return Ok(false);
    };

    let mut matched = false;
    let mut modified = false;
    let target_bytes = target_install_name.as_bytes();

    for (slice_off, slice_len) in slices {
        let slice = &mut data[slice_off..slice_off + slice_len];
        let Some(ncmds) = read_u32(slice, 16) else {
            continue;
        };
        let Some(sizeofcmds_raw) = read_u32(slice, 20) else {
            continue;
        };
        let mut sizeofcmds = sizeofcmds_raw as usize;
        let mut cmds_end = HEADER_SIZE_64 + sizeofcmds;
        if cmds_end > slice_len || ncmds as usize > sizeofcmds / 8 {
            continue;
        }

        let mut data_start = slice_len;
        let mut scan_cursor = HEADER_SIZE_64;
        for _ in 0..ncmds {
            if scan_cursor + 8 > cmds_end {
                break;
            }
            let Some(cmd) = read_u32(slice, scan_cursor) else {
                break;
            };
            let Some(sz_raw) = read_u32(slice, scan_cursor + 4) else {
                break;
            };
            let sz = sz_raw as usize;
            if sz < 8 || scan_cursor + sz > cmds_end {
                break;
            }
            if cmd == 0x19 {
                data_start = data_start.min(first_segment_data(
                    &slice[scan_cursor..scan_cursor + sz],
                    slice_len,
                )?);
            }
            scan_cursor += sz;
        }

        let mut cursor = HEADER_SIZE_64;
        for _ in 0..ncmds {
            if cursor + 8 > cmds_end {
                break;
            }
            let cmd = read_u32(slice, cursor).unwrap_or(0);
            let mut sz = read_u32(slice, cursor + 4).unwrap_or(0) as usize;
            if sz < 8 || cursor + sz > cmds_end {
                break;
            }
            let is_dylib_cmd = matches!(
                cmd,
                LC_LOAD_DYLIB | LC_LOAD_WEAK_DYLIB | LC_REEXPORT_DYLIB | LC_LOAD_UPWARD_DYLIB
            );
            if is_dylib_cmd
                && sz >= 24
                && let Some(str_off) = read_u32(slice, cursor + 8).map(|v| v as usize)
                && str_off >= 24
                && str_off < sz
                && let Some(existing) = read_lc_cstr(&slice[cursor..cursor + sz], str_off)
                && is_substrate_dep_path(&existing)
            {
                matched = true;
                if existing != target_install_name {
                    let needed_sz = (str_off + target_bytes.len() + 1).next_multiple_of(8);
                    if needed_sz <= sz {
                        let dst = &mut slice[cursor + str_off..cursor + sz];
                        dst.fill(0);
                        dst[..target_bytes.len()].copy_from_slice(target_bytes);
                        modified = true;
                    } else {
                        let delta = needed_sz - sz;
                        let new_cmds_end = cmds_end
                            .checked_add(delta)
                            .ok_or_else(|| macho_header_error("load command size overflow"))?;
                        if new_cmds_end > data_start
                            || new_cmds_end > slice_len
                            || slice[cmds_end..new_cmds_end].iter().any(|&b| b != 0)
                        {
                            return Err(macho_header_error(
                                "replacement install name does not fit the load command",
                            ));
                        }
                        slice.copy_within(cursor + sz..cmds_end, cursor + needed_sz);
                        cmds_end = new_cmds_end;
                        sizeofcmds += delta;
                        let needed_u32 = u32::try_from(needed_sz).map_err(macho_header_error)?;
                        let next_sizeofcmds =
                            u32::try_from(sizeofcmds).map_err(macho_header_error)?;
                        slice[cursor + 4..cursor + 8].copy_from_slice(&needed_u32.to_le_bytes());
                        slice[20..24].copy_from_slice(&next_sizeofcmds.to_le_bytes());
                        let dst = &mut slice[cursor + str_off..cursor + needed_sz];
                        dst.fill(0);
                        dst[..target_bytes.len()].copy_from_slice(target_bytes);
                        sz = needed_sz;
                        modified = true;
                    }
                }
            }
            cursor += sz;
        }
    }

    if modified {
        std::fs::write(dylib_path, &data).map_err(|e| {
            QlError::new(
                ErrorCode::Internal,
                format!("failed writing rewritten tweak dylib: {e}"),
                false,
            )
        })?;
    }
    Ok(matched)
}

/// Lowers `LC_BUILD_VERSION` (`minos` for iOS platform 2 only) and `LC_VERSION_MIN_IPHONEOS`
/// (`version`) to `major.minor.patch` across all `arm64`/`arm64e` slices of a thin or fat Mach-O
/// binary while leaving `sdk` untouched. Returns `Ok(true)` if the binary was modified.
pub fn patch_macho_minos(
    binary_path: &Path,
    major: u16,
    minor: u8,
    patch: u8,
) -> Result<bool, QlError> {
    const LC_VERSION_MIN_IPHONEOS: u32 = 0x0000_0025;
    const LC_BUILD_VERSION: u32 = 0x0000_0032;
    const PLATFORM_IOS: u32 = 2;
    const MAX_COMMAND_BYTES: usize = 16 * 1024 * 1024;
    let Ok(mut file) = std::fs::File::open(binary_path) else {
        return Ok(false);
    };
    let file_size = file.metadata().map_err(minos_io_error)?.len();
    let Ok(slices) = find_arm64_slices_in(&mut file, file_size) else {
        return Ok(false);
    };

    let target = (u32::from(major) << 16) | (u32::from(minor) << 8) | u32::from(patch);
    let mut updates: Vec<(u64, Vec<u8>)> = Vec::new();
    for (slice_start, slice_len) in slices {
        let mut header = [0; 32];
        file.seek(SeekFrom::Start(slice_start))
            .map_err(minos_io_error)?;
        file.read_exact(&mut header).map_err(minos_io_error)?;
        let ncmds = u32::from_le_bytes([header[16], header[17], header[18], header[19]]) as usize;
        let command_bytes =
            u32::from_le_bytes([header[20], header[21], header[22], header[23]]) as usize;
        if command_bytes > MAX_COMMAND_BYTES
            || command_bytes as u64 > slice_len - header.len() as u64
            || ncmds > command_bytes / 8
        {
            continue;
        }

        let mut commands = vec![0; command_bytes];
        file.read_exact(&mut commands).map_err(minos_io_error)?;
        let mut modified = false;
        let mut cursor = 0;
        let mut valid = true;
        for _ in 0..ncmds {
            let Some(command_header) = commands.get(cursor..cursor + 8) else {
                valid = false;
                break;
            };
            let cmd = u32::from_le_bytes([
                command_header[0],
                command_header[1],
                command_header[2],
                command_header[3],
            ]);
            let size = u32::from_le_bytes([
                command_header[4],
                command_header[5],
                command_header[6],
                command_header[7],
            ]) as usize;
            if size < 8 || !size.is_multiple_of(8) || cursor + size > commands.len() {
                valid = false;
                break;
            }
            let version_offset = match cmd {
                LC_BUILD_VERSION
                    if size >= 24
                        && u32::from_le_bytes([
                            commands[cursor + 8],
                            commands[cursor + 9],
                            commands[cursor + 10],
                            commands[cursor + 11],
                        ]) == PLATFORM_IOS =>
                {
                    Some(cursor + 12)
                }
                LC_VERSION_MIN_IPHONEOS if size >= 16 => Some(cursor + 8),
                _ => None,
            };
            if let Some(offset) = version_offset {
                let version = &mut commands[offset..offset + 4];
                if u32::from_le_bytes([version[0], version[1], version[2], version[3]]) > target {
                    version.copy_from_slice(&target.to_le_bytes());
                    modified = true;
                }
            }
            cursor += size;
        }
        if valid && cursor == commands.len() && modified {
            updates.push((slice_start + header.len() as u64, commands));
        }
    }

    if updates.is_empty() {
        return Ok(false);
    }
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .open(binary_path)
        .map_err(minos_io_error)?;
    for (offset, commands) in updates {
        output
            .seek(SeekFrom::Start(offset))
            .map_err(minos_io_error)?;
        output.write_all(&commands).map_err(minos_io_error)?;
    }
    Ok(true)
}

fn minos_io_error(error: std::io::Error) -> QlError {
    QlError::new(
        ErrorCode::Internal,
        format!("Mach-O deployment target patch failed: {error}"),
        false,
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {

    #[test]
    fn signed_app_groups_are_read_from_thin_and_universal_signatures() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("main.c");
        std::fs::write(&source, "int main(void) { return 0; }\n").unwrap();
        let entitlements = dir.path().join("groups.plist");
        std::fs::write(
            &entitlements,
            r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict>
            <key>com.apple.security.application-groups</key>
            <array><string>group.com.example.shared</string><string>group.com.example.widget</string></array>
            </dict></plist>"#,
        )
        .unwrap();
        for arches in [&["arm64"][..], &["arm64", "x86_64"][..]] {
            let binary = dir.path().join(format!("bin-{}", arches.len()));
            let mut clang = std::process::Command::new("/usr/bin/clang");
            for arch in arches {
                clang.args(["-arch", arch]);
            }
            assert!(
                clang
                    .args(["-mmacosx-version-min=14.0", "-o"])
                    .arg(&binary)
                    .arg(&source)
                    .status()
                    .unwrap()
                    .success()
            );
            let bytes = std::fs::read(&binary).unwrap();
            assert!(signed_app_groups(&bytes).is_empty());
            assert!(
                std::process::Command::new("/usr/bin/codesign")
                    .args(["--force", "--sign", "-", "--entitlements"])
                    .arg(&entitlements)
                    .arg(&binary)
                    .status()
                    .unwrap()
                    .success()
            );
            let bytes = std::fs::read(&binary).unwrap();
            assert_eq!(
                signed_app_groups(&bytes),
                ["group.com.example.shared", "group.com.example.widget"]
            );
            for cut in [0, 4, 64, bytes.len() / 2, bytes.len() - 1] {
                let _ = signed_app_groups(&bytes[..cut]);
            }
        }
    }
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn a_new_name_replaces_its_translations() {
        let root = tempfile::tempdir().unwrap();
        let app = root.path();
        let mut info = Dictionary::new();
        info.insert("CFBundleIdentifier".into(), "com.example.demo".into());
        info.insert("CFBundleDisplayName".into(), "Demo".into());
        Value::Dictionary(info)
            .to_file_xml(app.join("Info.plist"))
            .unwrap();
        for language in ["en", "ru", "de", "fr", "Base"] {
            std::fs::create_dir(app.join(format!("{language}.lproj"))).unwrap();
        }
        let strings = |language: &str| app.join(format!("{language}.lproj/InfoPlist.strings"));
        let mut english = Dictionary::new();
        english.insert("CFBundleDisplayName".into(), "Demo app".into());
        english.insert("NSCameraUsageDescription".into(), "Scan a code".into());
        Value::Dictionary(english)
            .to_file_binary(strings("en"))
            .unwrap();
        std::fs::write(
            strings("ru"),
            "/* Имя */\nCFBundleDisplayName = \"Демо\";\n\"CFBundleName\" = \"Демо 2\"; // конец",
        )
        .unwrap();
        // Neither a file without a name nor one that cannot be read is touched.
        std::fs::write(strings("de"), "\"NSCameraUsageDescription\" = \"Code\";").unwrap();
        std::fs::write(strings("fr"), b"\xff\xfeC\0F\0").unwrap();

        let untouched = PatchRecipe::default();
        let english_before = std::fs::read(strings("en")).unwrap();
        apply_patch_recipe(app, &untouched).unwrap();
        assert_eq!(std::fs::read(strings("en")).unwrap(), english_before);

        let recipe = PatchRecipe {
            custom_name: Some("Моё «имя»".into()),
            ..Default::default()
        };
        apply_patch_recipe(app, &recipe).unwrap();

        let read = |language: &str, key: &str| {
            let value = Value::from_file(strings(language)).unwrap();
            let translations = value.into_dictionary().unwrap();
            translations
                .get(key)
                .and_then(Value::as_string)
                .map(str::to_owned)
        };
        let name = recipe.custom_name.as_deref();
        assert_eq!(read("en", "CFBundleDisplayName").as_deref(), name);
        assert_eq!(read("en", "CFBundleName"), None);
        assert_eq!(
            read("en", "NSCameraUsageDescription").as_deref(),
            Some("Scan a code")
        );
        assert_eq!(read("ru", "CFBundleDisplayName").as_deref(), name);
        assert_eq!(read("ru", "CFBundleName").as_deref(), name);
        assert_eq!(
            std::fs::read_to_string(strings("de")).unwrap(),
            "\"NSCameraUsageDescription\" = \"Code\";"
        );
        assert_eq!(std::fs::read(strings("fr")).unwrap(), b"\xff\xfeC\0F\0");

        // The Info.plist editor can set the name as well.
        let edited = PatchRecipe {
            info_plist_overrides: [("CFBundleDisplayName".to_owned(), "Edited".into())].into(),
            ..Default::default()
        };
        apply_patch_recipe(app, &edited).unwrap();
        assert_eq!(read("ru", "CFBundleDisplayName").as_deref(), Some("Edited"));
        assert_eq!(read("ru", "CFBundleName").as_deref(), name);
    }

    #[test]
    fn custom_version_updates_display_and_build_versions() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("Info.plist");
        let mut info = plist::Dictionary::new();
        info.insert(
            "CFBundleIdentifier".to_owned(),
            Value::String("com.example.fixture".to_owned()),
        );
        info.insert("CFBundleVersion".to_owned(), Value::String("1".to_owned()));
        Value::Dictionary(info).to_file_xml(&path).unwrap();
        apply_patch_recipe(
            root.path(),
            &PatchRecipe {
                custom_version: Some("2.3.4".to_owned()),
                ..PatchRecipe::default()
            },
        )
        .unwrap();
        let info = Value::from_file(&path).unwrap();
        let info = info.as_dictionary().unwrap();
        assert_eq!(
            info.get("CFBundleVersion").and_then(Value::as_string),
            Some("2.3.4")
        );
        assert_eq!(
            info.get("CFBundleShortVersionString")
                .and_then(Value::as_string),
            Some("2.3.4")
        );
    }

    #[test]
    fn parses_first_file_section_offset_from_segment_metadata() {
        let mut segment = vec![0u8; 72 + 80];
        segment[64..68].copy_from_slice(&1u32.to_le_bytes());
        segment[120..124].copy_from_slice(&192u32.to_le_bytes());
        assert_eq!(first_segment_data(&segment, 4096).unwrap(), 192);
        assert!(first_segment_data(&segment[..100], 4096).is_err());
    }

    #[test]
    fn executable_path_must_name_one_regular_bundle_file() {
        let bundle = tempfile::tempdir().unwrap();
        let path = bundle.path().join("Demo");
        std::fs::write(&path, b"fixture").unwrap();
        assert_eq!(
            bundle_executable_path(bundle.path(), "Demo").unwrap(),
            Some(path)
        );
        assert_eq!(bundle_executable_path(bundle.path(), "").unwrap(), None);

        for name in [".", "..", "Subdirectory/Demo", "Demo/"] {
            let err = bundle_executable_path(bundle.path(), name).unwrap_err();
            assert_eq!(err.code, ErrorCode::IpaPathTraversalBlocked);
        }
    }

    #[test]
    fn plist_override_must_keep_executable_a_regular_file() {
        let bundle = tempfile::tempdir().unwrap();
        let info = bundle.path().join("Info.plist");
        let mut plist = Dictionary::new();
        plist.insert(
            "CFBundleExecutable".to_owned(),
            Value::String("Demo".to_owned()),
        );
        Value::Dictionary(plist).to_file_xml(&info).unwrap();
        let original = std::fs::read(&info).unwrap();
        std::fs::create_dir(bundle.path().join("Resources")).unwrap();

        let recipe = PatchRecipe {
            info_plist_overrides: BTreeMap::from([(
                "CFBundleExecutable".to_owned(),
                serde_json::Value::String("Resources".to_owned()),
            )]),
            ..PatchRecipe::default()
        };
        let err = apply_patch_recipe(bundle.path(), &recipe).unwrap_err();
        assert_eq!(err.code, ErrorCode::IpaPathTraversalBlocked);
        assert_eq!(std::fs::read(info).unwrap(), original);
    }

    pub(super) fn synthetic_thin_arm64_macho() -> Vec<u8> {
        let mut buf = vec![0u8; 4096];
        buf[0..4].copy_from_slice(&0xfeed_facfu32.to_le_bytes()); // MH_MAGIC_64
        buf[4..8].copy_from_slice(&0x0100_000cu32.to_le_bytes()); // CPU_TYPE_ARM64
        buf
    }

    #[test]
    fn tweak_libraries_need_arm64_code_and_never_replace_a_different_library() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("Fixture.app");
        std::fs::create_dir_all(&app).unwrap();
        let tweak = dir.path().join("Tweak.dylib");
        std::fs::write(&tweak, synthetic_thin_arm64_macho()).unwrap();
        assert_eq!(inject_tweak(&app, "", &tweak).unwrap(), ["Tweak.dylib"]);
        // Applying the same tweak again keeps the identical copy.
        assert_eq!(inject_tweak(&app, "", &tweak).unwrap(), ["Tweak.dylib"]);

        let mut changed = synthetic_thin_arm64_macho();
        changed[100] = 1;
        std::fs::write(&tweak, &changed).unwrap();
        let err = inject_tweak(&app, "", &tweak).unwrap_err();
        assert_eq!(err.code, ErrorCode::IpaUnsupportedBundle);
        assert!(err.message.contains("already exists"), "{}", err.message);
        assert_eq!(
            std::fs::read(app.join("Frameworks/Tweak.dylib")).unwrap(),
            synthetic_thin_arm64_macho()
        );

        let mut x86 = synthetic_thin_arm64_macho();
        x86[4..8].copy_from_slice(&0x0100_0007u32.to_le_bytes()); // CPU_TYPE_X86_64
        for (name, bytes) in [
            ("Intel.dylib", x86),
            ("Text.dylib", b"not a library".to_vec()),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            let err = inject_tweak(&app, "", &path).unwrap_err();
            assert_eq!(err.code, ErrorCode::IpaUnsupportedBundle);
            assert!(err.message.contains("no arm64 code"), "{}", err.message);
        }
    }

    #[test]
    fn read_only_files_can_be_patched_and_injected() {
        let read_only = std::fs::Permissions::from_mode(0o444);
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source/Payload/Fixture.app");
        std::fs::create_dir_all(&source).unwrap();
        let mut info = Dictionary::new();
        info.insert("CFBundleIdentifier".into(), "org.example.app".into());
        info.insert("CFBundleExecutable".into(), "Fixture".into());
        Value::Dictionary(info)
            .to_file_xml(source.join("Info.plist"))
            .unwrap();
        std::fs::write(source.join("Fixture"), synthetic_thin_arm64_macho()).unwrap();
        for name in ["Info.plist", "Fixture"] {
            std::fs::set_permissions(source.join(name), read_only.clone()).unwrap();
        }
        let ipa = dir.path().join("fixture.ipa");
        archive::pack_ipa(&dir.path().join("source"), &ipa).unwrap();
        let app = archive::unpack_ipa_safe(&ipa, &dir.path().join("unpacked")).unwrap();

        let tweak = dir.path().join("Tweak.dylib");
        std::fs::write(&tweak, synthetic_thin_arm64_macho()).unwrap();
        std::fs::set_permissions(&tweak, read_only).unwrap();
        let recipe = PatchRecipe {
            custom_name: Some("Renamed".into()),
            inject_tweaks: vec![tweak.clone()],
            ..Default::default()
        };
        apply_patch_recipe(&app, &recipe).unwrap();

        let info = Value::from_file(app.join("Info.plist")).unwrap();
        assert_eq!(
            info.as_dictionary().unwrap()["CFBundleDisplayName"].as_string(),
            Some("Renamed")
        );
        // The signer rewrites each library in place, and the chosen file stays as it was.
        let copy = app.join("Frameworks/Tweak.dylib");
        assert_eq!(copy.metadata().unwrap().permissions().mode() & 0o777, 0o644);
        assert_eq!(
            tweak.metadata().unwrap().permissions().mode() & 0o777,
            0o444
        );
    }

    #[test]
    fn inject_lc_load_dylib_supports_thin_and_fat_and_is_idempotent() {
        let dir = std::env::temp_dir().join(format!("ql-macho-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Thin Mach-O + idempotency + LC_RPATH
        let thin_path = dir.join("thin_bin");
        std::fs::write(&thin_path, synthetic_thin_arm64_macho()).unwrap();
        inject_lc_load_dylib(&thin_path, "@rpath/demo.dylib").unwrap();
        inject_lc_load_dylib(&thin_path, "@rpath/demo.dylib").unwrap();
        ensure_lc_rpath(&thin_path, "@executable_path/Frameworks").unwrap();
        ensure_lc_rpath(&thin_path, "@executable_path/Frameworks").unwrap();
        let bytes = std::fs::read(&thin_path).unwrap();
        let ncmds = u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        assert_eq!(ncmds, 2);

        // Fat Mach-O with arm64 slice at offset 4096
        let mut fat = vec![0u8; 4096];
        fat[0..4].copy_from_slice(&0xcafe_babeu32.to_be_bytes());
        fat[4..8].copy_from_slice(&1u32.to_be_bytes());
        fat[8..12].copy_from_slice(&0x0100_000cu32.to_be_bytes());
        fat[16..20].copy_from_slice(&4096u32.to_be_bytes());
        fat[20..24].copy_from_slice(&4096u32.to_be_bytes());
        fat.extend_from_slice(&synthetic_thin_arm64_macho());
        let fat_path = dir.join("fat_bin");
        std::fs::write(&fat_path, &fat).unwrap();
        inject_lc_load_dylib(&fat_path, "@rpath/demo.dylib").unwrap();
        let fat_after = std::fs::read(&fat_path).unwrap();
        let fat_ncmds = u32::from_le_bytes([
            fat_after[4096 + 16],
            fat_after[4096 + 17],
            fat_after[4096 + 18],
            fat_after[4096 + 19],
        ]);
        assert_eq!(fat_ncmds, 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rewrite_tweak_substrate_deps_rewrites_in_place() {
        let dir = std::env::temp_dir().join(format!("ql-sub-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let tweak = dir.join("tweak.dylib");
        std::fs::write(&tweak, synthetic_thin_arm64_macho()).unwrap();
        inject_lc_load_dylib(
            &tweak,
            "/Library/Frameworks/CydiaSubstrate.framework/CydiaSubstrate",
        )
        .unwrap();
        inject_lc_load_dylib(&tweak, "/usr/lib/libsubstrate.dylib").unwrap();

        let matched = rewrite_tweak_substrate_deps(&tweak, "@rpath/libellekit.dylib").unwrap();
        assert!(matched);
        let patched = std::fs::read(&tweak).unwrap();
        let text = String::from_utf8_lossy(&patched);
        assert!(text.contains("@rpath/libellekit.dylib"));
        assert!(!text.contains("/usr/lib/libsubstrate.dylib"));
        assert!(!text.contains("/Library/Frameworks/CydiaSubstrate.framework/CydiaSubstrate"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn minimum_os_patch_keeps_large_binary_payload_intact() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("LargeBinary");
        let mut macho = synthetic_thin_arm64_macho();
        macho[16..20].copy_from_slice(&1u32.to_le_bytes());
        macho[20..24].copy_from_slice(&16u32.to_le_bytes());
        macho[32..36].copy_from_slice(&0x25u32.to_le_bytes());
        macho[36..40].copy_from_slice(&16u32.to_le_bytes());
        macho[40..44].copy_from_slice(&0x0010_0000u32.to_le_bytes());
        let mut file = std::fs::File::create(&path).unwrap();
        file.write_all(&macho).unwrap();
        let tail = 200 * 1024 * 1024;
        file.seek(SeekFrom::Start(tail)).unwrap();
        file.write_all(b"fixture").unwrap();
        drop(file);

        assert!(patch_macho_minos(&path, 7, 0, 0).unwrap());
        assert!(!patch_macho_minos(&path, 7, 0, 0).unwrap());
        let mut file = std::fs::File::open(&path).unwrap();
        assert_eq!(file.metadata().unwrap().len(), tail + 7);
        file.seek(SeekFrom::Start(tail)).unwrap();
        let mut value = [0; 7];
        file.read_exact(&mut value).unwrap();
        assert_eq!(&value, b"fixture");
    }

    proptest! {
        #[test]
        fn minimum_os_patch_only_changes_the_target_field(
            original in 0u32..=0x00ff_ffff,
            target in any::<(u16, u8, u8)>(),
            sdk in any::<u32>(),
            tail in proptest::collection::vec(any::<u8>(), 0..4096),
        ) {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("AppBin");
            let mut fixture = synthetic_thin_arm64_macho();
            fixture[16..20].copy_from_slice(&1u32.to_le_bytes());
            fixture[20..24].copy_from_slice(&16u32.to_le_bytes());
            fixture[32..36].copy_from_slice(&0x25u32.to_le_bytes());
            fixture[36..40].copy_from_slice(&16u32.to_le_bytes());
            fixture[40..44].copy_from_slice(&original.to_le_bytes());
            fixture[44..48].copy_from_slice(&sdk.to_le_bytes());
            fixture.extend_from_slice(&tail);
            std::fs::write(&path, &fixture).unwrap();

            let (major, minor, patch) = target;
            let packed = u32::from_be_bytes([major.to_be_bytes()[0], major.to_be_bytes()[1], minor, patch]);
            let changed = patch_macho_minos(&path, major, minor, patch).unwrap();
            prop_assert_eq!(changed, original > packed);
            fixture[40..44].copy_from_slice(&original.min(packed).to_le_bytes());
            prop_assert_eq!(std::fs::read(&path).unwrap(), fixture);
            prop_assert!(!patch_macho_minos(&path, major, minor, patch).unwrap());
        }
    }

    #[test]
    fn patch_macho_minos_lowers_build_version_and_version_min_preserving_sdk() {
        let dir = std::env::temp_dir().join(format!("ql-minos-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let mut bin = synthetic_thin_arm64_macho();
        // 2 load commands: LC_BUILD_VERSION (24 bytes) + LC_VERSION_MIN_IPHONEOS (16 bytes)
        bin[16..20].copy_from_slice(&2u32.to_le_bytes());
        bin[20..24].copy_from_slice(&40u32.to_le_bytes());

        // LC_BUILD_VERSION at offset 32: platform=2 (iOS), minos=16.1.0, sdk=18.0.0
        bin[32..36].copy_from_slice(&0x0000_0032u32.to_le_bytes());
        bin[36..40].copy_from_slice(&24u32.to_le_bytes());
        bin[40..44].copy_from_slice(&2u32.to_le_bytes());
        bin[44..48].copy_from_slice(&0x0010_0100u32.to_le_bytes());
        bin[48..52].copy_from_slice(&0x0012_0000u32.to_le_bytes());

        // LC_VERSION_MIN_IPHONEOS at offset 56: version=12.4.0, sdk=14.0.0
        bin[56..60].copy_from_slice(&0x0000_0025u32.to_le_bytes());
        bin[60..64].copy_from_slice(&16u32.to_le_bytes());
        bin[64..68].copy_from_slice(&0x000c_0400u32.to_le_bytes());
        bin[68..72].copy_from_slice(&0x000e_0000u32.to_le_bytes());

        let path = dir.join("AppBin");
        std::fs::write(&path, &bin).unwrap();

        assert!(patch_macho_minos(&path, 7, 0, 0).unwrap());
        let after = std::fs::read(&path).unwrap();
        assert_eq!(
            u32::from_le_bytes([after[44], after[45], after[46], after[47]]),
            0x0007_0000
        );
        assert_eq!(
            u32::from_le_bytes([after[48], after[49], after[50], after[51]]),
            0x0012_0000
        );
        assert_eq!(
            u32::from_le_bytes([after[64], after[65], after[66], after[67]]),
            0x0007_0000
        );
        assert_eq!(
            u32::from_le_bytes([after[68], after[69], after[70], after[71]]),
            0x000e_0000
        );
        // Second call is a no-op
        assert!(!patch_macho_minos(&path, 7, 0, 0).unwrap());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn patches_multiple_arm64_slices_rootless_reexport_and_skips_non_ios_build_version() {
        let dir = tempfile::tempdir().unwrap();

        // Build a 2-slice fat binary (arm64 + arm64e) for minos + dylib injection
        let mut s1 = synthetic_thin_arm64_macho();
        s1[16..20].copy_from_slice(&2u32.to_le_bytes());
        s1[20..24].copy_from_slice(&48u32.to_le_bytes());
        // slice 1 cmd 0: LC_BUILD_VERSION iOS (platform=2), minos 16.0.0
        s1[32..36].copy_from_slice(&0x32u32.to_le_bytes());
        s1[36..40].copy_from_slice(&24u32.to_le_bytes());
        s1[40..44].copy_from_slice(&2u32.to_le_bytes());
        s1[44..48].copy_from_slice(&0x0010_0000u32.to_le_bytes());
        // slice 1 cmd 1: LC_BUILD_VERSION macOS (platform=1), minos 15.0.0 — must NOT be changed
        s1[56..60].copy_from_slice(&0x32u32.to_le_bytes());
        s1[60..64].copy_from_slice(&24u32.to_le_bytes());
        s1[64..68].copy_from_slice(&1u32.to_le_bytes());
        s1[68..72].copy_from_slice(&0x000f_0000u32.to_le_bytes());

        let mut s2 = synthetic_thin_arm64_macho();
        s2[8..12].copy_from_slice(&2u32.to_le_bytes()); // cpusubtype arm64e
        s2[16..20].copy_from_slice(&1u32.to_le_bytes());
        s2[20..24].copy_from_slice(&24u32.to_le_bytes());
        s2[32..36].copy_from_slice(&0x32u32.to_le_bytes());
        s2[36..40].copy_from_slice(&24u32.to_le_bytes());
        s2[40..44].copy_from_slice(&2u32.to_le_bytes());
        s2[44..48].copy_from_slice(&0x0011_0000u32.to_le_bytes());

        let s1_off = 4096usize;
        let s2_off = s1_off + s1.len();
        let mut fat = vec![0u8; s2_off + s2.len()];
        fat[0..4].copy_from_slice(&[0xca, 0xfe, 0xba, 0xbe]);
        fat[4..8].copy_from_slice(&2u32.to_be_bytes());
        // arch 0
        fat[8..12].copy_from_slice(&0x0100_000cu32.to_be_bytes());
        fat[16..20].copy_from_slice(&(s1_off as u32).to_be_bytes());
        fat[20..24].copy_from_slice(&(s1.len() as u32).to_be_bytes());
        // arch 1
        fat[28..32].copy_from_slice(&0x0100_000cu32.to_be_bytes());
        fat[32..36].copy_from_slice(&2u32.to_be_bytes());
        fat[36..40].copy_from_slice(&(s2_off as u32).to_be_bytes());
        fat[40..44].copy_from_slice(&(s2.len() as u32).to_be_bytes());
        fat[s1_off..s2_off].copy_from_slice(&s1);
        fat[s2_off..].copy_from_slice(&s2);

        let fat_path = dir.path().join("FatApp");
        std::fs::write(&fat_path, &fat).unwrap();

        assert!(patch_macho_minos(&fat_path, 14, 0, 0).unwrap());
        let patched = std::fs::read(&fat_path).unwrap();
        // Both iOS commands patched, macOS platform=1 left untouched
        assert_eq!(
            u32::from_le_bytes(patched[s1_off + 44..s1_off + 48].try_into().unwrap()),
            0x000e_0000
        );
        assert_eq!(
            u32::from_le_bytes(patched[s1_off + 68..s1_off + 72].try_into().unwrap()),
            0x000f_0000
        );
        assert_eq!(
            u32::from_le_bytes(patched[s2_off + 44..s2_off + 48].try_into().unwrap()),
            0x000e_0000
        );

        // inject_lc_load_dylib patches BOTH slices in the fat binary
        inject_lc_load_dylib(&fat_path, "@rpath/Sample.dylib").unwrap();
        let after_inject = std::fs::read(&fat_path).unwrap();
        assert_eq!(read_u32(&after_inject[s1_off..], 16), Some(3));
        assert_eq!(read_u32(&after_inject[s2_off..], 16), Some(2));

        // Rootless /var/jb/usr/lib/libellekit.dylib under LC_REEXPORT_DYLIB expands cleanly in header padding
        let mut tweak = synthetic_thin_arm64_macho();
        let dep = b"/var/jb/usr/lib/libellekit.dylib\0";
        let cmd_sz = (24 + dep.len()).next_multiple_of(8);
        tweak[16..20].copy_from_slice(&1u32.to_le_bytes());
        tweak[20..24].copy_from_slice(&(cmd_sz as u32).to_le_bytes());
        tweak[32..36].copy_from_slice(&0x8000_001fu32.to_le_bytes()); // LC_REEXPORT_DYLIB
        tweak[36..40].copy_from_slice(&(cmd_sz as u32).to_le_bytes());
        tweak[40..44].copy_from_slice(&24u32.to_le_bytes());
        tweak[56..56 + dep.len()].copy_from_slice(dep);
        let tweak_path = dir.path().join("Rootless.dylib");
        std::fs::write(&tweak_path, &tweak).unwrap();
        let longer = "@rpath/CydiaSubstrate.framework/CydiaSubstrate";
        assert!(rewrite_tweak_substrate_deps(&tweak_path, longer).unwrap());
        let rewritten = std::fs::read(&tweak_path).unwrap();
        let new_sz = read_u32(&rewritten, 36).unwrap() as usize;
        assert_eq!(
            read_lc_cstr(&rewritten[32..32 + new_sz], 24).as_deref(),
            Some(longer)
        );
    }

    #[test]
    fn bundle_id_cascade_respects_dot_boundary_watchkit_extensions_and_app_clips() {
        let app = tempfile::tempdir().unwrap();
        for rel in [
            "",
            "PlugIns/Share.appex",
            "PlugIns/Lookalike.appex",
            "Extensions/Action.appex",
            "Watch/Watch.app",
            "AppClips/Clip.app",
        ] {
            std::fs::create_dir_all(app.path().join(rel)).unwrap();
        }
        let write_plist = |rel: &str, entries: Vec<(&str, &str)>| {
            let mut d = Dictionary::new();
            for (k, v) in entries {
                d.insert(k.to_owned(), Value::String(v.to_owned()));
            }
            Value::Dictionary(d)
                .to_file_xml(app.path().join(rel).join("Info.plist"))
                .unwrap();
        };
        write_plist("", vec![("CFBundleIdentifier", "com.example.foo")]);
        write_plist(
            "PlugIns/Share.appex",
            vec![("CFBundleIdentifier", "com.example.foo.share")],
        );
        write_plist(
            "PlugIns/Lookalike.appex",
            vec![("CFBundleIdentifier", "com.example.foo2.extra")],
        );
        write_plist(
            "Extensions/Action.appex",
            vec![("CFBundleIdentifier", "com.example.foo.action")],
        );
        write_plist(
            "Watch/Watch.app",
            vec![
                ("CFBundleIdentifier", "com.example.foo.watchkitapp"),
                ("WKCompanionAppBundleIdentifier", "com.example.foo"),
                ("WKAppBundleIdentifier", "com.example.foo.watchkitapp"),
            ],
        );
        write_plist(
            "AppClips/Clip.app",
            vec![("CFBundleIdentifier", "com.example.foo.Clip")],
        );

        apply_patch_recipe(
            app.path(),
            &PatchRecipe {
                custom_bundle_id: Some("org.renamed.bar".to_owned()),
                ..PatchRecipe::default()
            },
        )
        .unwrap();

        let read_id = |rel: &str, key: &str| {
            Value::from_file(app.path().join(rel).join("Info.plist"))
                .unwrap()
                .as_dictionary()
                .unwrap()
                .get(key)
                .and_then(Value::as_string)
                .unwrap()
                .to_owned()
        };
        assert_eq!(
            read_id("PlugIns/Share.appex", "CFBundleIdentifier"),
            "org.renamed.bar.share"
        );
        assert_eq!(
            read_id("PlugIns/Lookalike.appex", "CFBundleIdentifier"),
            "com.example.foo2.extra"
        );
        assert_eq!(
            read_id("Extensions/Action.appex", "CFBundleIdentifier"),
            "org.renamed.bar.action"
        );
        assert_eq!(
            read_id("Watch/Watch.app", "CFBundleIdentifier"),
            "org.renamed.bar.watchkitapp"
        );
        assert_eq!(
            read_id("Watch/Watch.app", "WKCompanionAppBundleIdentifier"),
            "org.renamed.bar"
        );
        assert_eq!(
            read_id("Watch/Watch.app", "WKAppBundleIdentifier"),
            "org.renamed.bar.watchkitapp"
        );
        assert_eq!(
            read_id("AppClips/Clip.app", "CFBundleIdentifier"),
            "org.renamed.bar.Clip"
        );
    }
}
